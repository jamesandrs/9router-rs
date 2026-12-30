# Porting with rust-anything

Behavior is ported using
[rust-anything](https://github.com/erkamyaman/rust-anything), from the
source that actually works per lane:

- **Zen free + Kilo free:** [bansos-router-go](https://github.com/jamesandrs/bansos-router-go)
  — device-verified against the gates. The original
  [9router-go](https://github.com/luqman-v1/9router-go) Zen free lane
  does not work, so it is a secondary reference for these lanes, never
  the recording source.
- **Everything else:** [9router-go](https://github.com/luqman-v1/9router-go),
  with [9Router](https://github.com/decolua/9router) as reference where
  they differ.
This is mandatory, not a preference: hand-written behavior without a
recorded parity check does not land.

## The loop, per unit

```bash
cargo install rust-anything        # latest, always
rust-anything analyze <9router-go> # ranked units, readiness, risks
rust-anything bridge <9router-go> <unit>
rust-anything record <crate>       # what the original returns/throws/prints
# write the Rust unit
rust-anything diff <crate>         # replay the recording against Rust
rust-anything gate <crate>         # behavior + build + tests + review checks
```

A unit is done when `gate` passes. The gate report's first line names what
the recording did not cover; that gap is recorded in the ledger below, not
waved away. Recordings use synthetic inputs only — no real keys, sessions
or user traffic.

For whole-server behavior (streaming frames, error reshaping, header
order) the `app` commands (`app capture`, `app replay`, `app shadow`) are
the equivalent loop against the running Go server.

## Scope order

1. OpenCode Zen (free) lane end to end.
2. Kilo Code (free) lane.
3. Translator formats, storage, dashboard, remaining providers — ordered
   by `rust-anything analyze`, not by enthusiasm.

The full Go tree is ~246k lines; porting all of it up front was assessed
and rejected. Lanes land one at a time, each gated, each usable.

## Refactor B–D ledger (device PASS 2026-12-25)

Zero-behavior structure refactor, one direct-main commit per
slice, Pax moves-only gate per slice. Final head `7f7ebd5`;
Jayden device PASS ("Done", 2026-12-25 SGT, attested
artifact: health/dashboard/doctor sync counts/chat +
visual unchanged). Chain: U3 ledger `a497959` → B
`800909f` (router-server `lib.rs` 10,385 → 277 lines, 21
domain modules ≤627, routes 373=373, cargo 332) → C
`8331d8d` (guardrails 4,569 → 140 wiring + submodules
≤757; config → 25-line shim + domain files ≤800; move
99.66% verbatim, inventories empty, cargo 332, smoke
24/24) → D `7f7ebd5` (323 web files moved verbatim to
`app/`/`features/`/`shared/`/`styles/`; routes 119=119,
bundle chunk sizes identical, CSS byte-identical, web
suite 1,306 passed/16 skipped both sides).

Known residue, with disposition:

- **B duplicate commit.** First B snapshot push timed out
  and landed late as `62d96b3`; the retry `800909f` has
  identical content (same `lib.rs` blob). Removed in
  the 2026-12-25 duplicate-history rewrite below
  (kept twin remapped `800909f` → `ace4126`).
- **D legacy shims (323, sunset).** The snapshot push
  cannot delete files, so each moved file's old
  `components/`/`lib/` path keeps a minimal shim (`.ts`
  `export *`; `.svelte` spread-props wrapper + module
  type re-exports). Sunset rule: **no new imports from
  legacy paths** — new code imports `app/`/`features/`/
  `shared/` real paths only; shims exist solely so old
  paths keep resolving. A later delete-capable pass
  drops all 323.
- **D unmoved exceptions (28, named).** A spread-props
  wrapper cannot forward `bind:`, so these 27
  `$bindable` components stayed at legacy paths:
  `components/ApiKeyCreateModal.svelte`,
  `components/CombosView.svelte`,
  `components/CommandPalette.svelte`,
  `components/QuotaResetModals.svelte`,
  `components/Sidebar.svelte`,
  `components/TunnelSection.svelte`,
  `components/UpdateModal.svelte`,
  `components/analytics/UsageChart.svelte`,
  `components/combos/CombosView.svelte`,
  `components/connections/ApplyProxyModal.svelte`,
  `components/connections/ConnectionsView.svelte`,
  `components/connections/CustomJsonFields.svelte`,
  `components/connections/ExtraBodyField.svelte`,
  `components/connections/ModelSearchBar.svelte`,
  `components/connections/ProviderNodeLimitsField.svelte`,
  `components/connections/oauth/KiroConnectPanel.svelte`,
  `components/jailbreak/JailbreakBindModal.svelte`,
  `components/jailbreak/JailbreakPresetModal.svelte`,
  `components/jailbreak/JailbreakTestMatch.svelte`,
  `components/profile/BrandingCard.svelte`,
  `components/profile/ProfileLayoutEditor.svelte`,
  `components/profile/RoutingStrategyCard.svelte`,
  `components/profile/SsoCard.svelte`,
  `components/quota/QuotaTrackerControls.svelte`,
  `components/token-saver/TokenSaverHeadroom.svelte`,
  `components/tunnel/TunnelCloudflareTab.svelte`,
  `lib/ui/Input.svelte`; plus
  `components/models/ModelsToolbar.svelte` (instance
  export `focusSearch` via `bind:this`, which a wrapper
  cannot re-export). Design: they move only in the
  delete-capable pass (real file move, imports updated),
  never via wrapper — wrapper forwarding would change
  two-way binding/instance semantics. No permanent
  exception intended.
- **Process gate for the next refactor.** One commit per
  slice; a slice starts only after the previous slice's
  local gate passes (cargo count unchanged + fmt/clippy,
  or `vp build` + web tests, plus fresh smoke incl.
  slice legs); diff is moves + import/module/visibility
  only, every non-move logic line enumerated in the
  commit; route/config inventories diff-empty; Pax
  moves-only gate before device claim.

## Refactor E + alerts + caveman ledger (stacked 2026-12-25, device PASS)

Stacked on `c957b1f`, one commit per slice, local gate
PASS, **device PASS** 2026-12-25 (Jayden "Done", with
the alert-text and confirm/prompt follow-ups; recorded
in the rewrite ledger below — SHAs in this section are
pre-rewrite, mapping below):

- E1 `81537b9` router-server folders
  (`dashboard/ forward/ routes/ sync/ tests/`), prefix
  files 28 → 0, old paths deleted, no shims.
- E2 `69561ad` core/providers/translator folders
  (`pricing/ config/store zen/ models/ json/ tools/
  responses/endpoint`), prefix files 13 → 0, public
  paths preserved by re-export, internal imports real.
- E3 `7ae9965` web shim deletion: `web/src/components/`
  + `web/src/lib/` gone (325 shims), 27 bindable
  components at real `app/features/shared` paths, six
  orphaned caveman wenyan/Indonesian assets deleted.
- Alerts `d17ca3c`: all 61 remaining `alert()` sites →
  shared FIFO AlertDialog queue (`showAlertDialog`,
  one `AlertDialogHost`); `confirm`/`prompt` untouched.
  Stacking fix enumerated: import depth in
  `TunnelSection`/`ApiKeyCreateModal` (`../` → `../../`
  after E3 move); other E3-moved files already correct.
- Caveman `94fd130`: lite/full/ultra only, original
  prompts verbatim (hashes lite `0a4dda56`, full
  `450df384`, ultra `aebcba89`), preserve-dominant-
  language rule kept. **Supersedes the `c957b1f`
  "English only" wording** — no always-English clause;
  wenyan is original-but-removed by Jayden's choice,
  Indonesian prompt trio/selector were Go-local,
  Indonesian input-compression patterns retained.
- Prefix/shim exceptions: `guardrails/` is already a
  domain folder; inside it `stream_extract`,
  `test_support`, `tests_*` keep underscore names
  (slice-C split, out of E scope). Web root
  `main.ts`/`index.css`/`vite-env.d.ts` are framework
  entries. Largest server files remain pre-existing
  monoliths (`activity` 3,110, `dashboard/stub` 3,065,
  `keys` 3,006, `rtk` 2,786 lines) — **Refactor F**
  (split to ≤800) is planned **after** this stack is
  device-verified, not in this stack.
- Stacked gate evidence: cargo 332 passed, fmt clean,
  clippy workspace all-targets `-D warnings` complete
  clean, `vp build` PASS, web 114 files / 1,321 passed
  / 16 skipped after `vendor-fonts` (pre-vendor run:
  1,317 passed, only 4 icon-font ENOENT failures —
  the E3-method 4; the alerts-method 11 added
  clipboard/pwa environment failures that pass in the
  stacked run with dist+vendor present), route
  literals vs `c957b1f` identical (246 unique),
  `alert()` call sites 0, fresh isolated smoke
  health/doctor/dashboard/models/login 200, caveman
  preview lite/full/ultra + wenyan-heals-full with
  preserve-language line, Indonesian filler stripped,
  clean SIGTERM stop.

## Duplicate-history rewrite + stack device PASS (2026-12-25)

Device PASS: Jayden "Done" 2026-12-25 for the Refactor
E/alerts/caveman stack plus alert-text (`77e7bb1`) and
confirm/prompt (`ed59799`) follow-ups, at pre-rewrite
head `ed597992d1c0fca989614e1eead2022fd0026124`.

Jayden then force-pushed the duplicate-history rewrite
with `--force-with-lease` on exact `ed59799`: 161 → 158
commits, dropping only the first of each adjacent
identical-tree duplicate pair — U1
`437b45c56db7bb6fa01db1985b49ff71c52e7892`, U2
`d773491908812ba59d9a87e79fc7fdb7021bce79`, B
`62d96b3acb2a77260252df80cf844fb66336b427` — no other
duplicates in history, no content edits. New head
`55d33e283113a3b92389e57395a22150f750477f`, tree
`aa9f1e91728fc809504582cb204ffd0ff47518f7` identical to
the device-PASS tree (final diff empty, workflow files
byte-identical). All 158 preserved commits keep tree,
raw message, and author/committer name/email/date
(script-compared, 0 mismatches); 132 pre-U1 SHAs are
unchanged, 26 remapped. Key mapping: U1 kept
`8a4bbdf` → `4265d1b`, U2 kept `be5a59e` → `7adcaa1`,
B kept `800909f` → `ace4126`, stack `f60d7a3` →
`cc8b26d`, alert text `77e7bb1` → `0a23839`, final
`ed59799` → `55d33e2`.

Backup branch `backup-pre-rewrite-ed59799` (old head
`ed59799`) is retained until device PASS on the
rewritten head and deleted only on Jayden's word.
Existing clones must not pull-merge old main: fresh
clone, or in a clean clone `git fetch origin` +
`git reset --hard origin/main` (stash/commit local
work first). Pre-rewrite SHA references from U1 onward
resolve via this table:

| Old | New |
| --- | --- |
| `8a4bbdfadb71ef40cd59e7acef31eb2afed11610` | `4265d1b2c79c4c2d485d20ba8c73078b967bb1e8` |
| `d5bf464398f8a43b41617109c919cb81b22ff5a0` | `a90a97904a686cb8b515bd798ad5d2aed2d56a0f` |
| `be5a59e2010b024e3ca75761cf9b9f528ff5c66e` | `7adcaa1446aac920e8c6c18ad3e99c8607fa48a1` |
| `7e1f1d48b11d094a38397b14ce31a4c00eb84f8c` | `2b597a445f2835e1dc1aa362154dd01e0a161dd6` |
| `0ac58a08335c843c4b9bf3e862f1e12ecdaa9e2b` | `f9f8faddff8032719eb44364bbd678d4cf06319e` |
| `288ec9437e04a77bc73a9e9d2d9f42ed4f59abc8` | `6b451dde6d19c0c2232964a7e6363fac452af05b` |
| `be3ee75f3ee2a8ac4f9075543193b3b9b76a03be` | `f3861f768790ee17c337b89e4c4227657cf0db56` |
| `0590ff8f37d9bbfd9458595db573b1c9756f215b` | `b4b77b5219340aa4a2d088ef64cc57e4f629b3f7` |
| `235058d77a3651030edfa438a7a2906b6ad1fa09` | `8fe97e3537cea6b5e4d356cddece98319447528c` |
| `6b2fefc41ba88283589eca258bec8595028e63e0` | `e1220235fe750fd00bc3dea5c0bc23d700b15825` |
| `32db0e1d45114c79be9d9b1ef0fd68b5d8f7d42a` | `fa566f690d0b7709c264bc0a697fcdadc79cf7be` |
| `a497959e649d8e1bf990fbe335d24e2317412519` | `5a8e7fd3dcdf415e32c911b3d64f2d9938f18c90` |
| `800909f720af48a3b0bc9caabdef3bb1dcf01aef` | `ace41265d202200b8864d41af94f27356889b4f9` |
| `8331d8dc610639a0e579fb6120c126d4d201c25a` | `f6150bcda89d53d8ca5469f8e51d2bee022adf15` |
| `7f7ebd5f5179d8675504e040e7995c356e110c37` | `9115dbcef0414097f0018580f06b42d18c0d5df2` |
| `649b4202336496fc800aac5f5fb199f5fbefc384` | `ea98a04e99b1c61ab84bdd95eca9c3cc24107fb7` |
| `b81c644184ce0415ba12e10c2f369466ee6711b6` | `16307f3f12bc7b4800802a9ac04d350a0b3d671e` |
| `c957b1f3e7231ec97e2a0b30687a1b07472f0081` | `9acb147ded83601d94f1bad1b62d2d21948bfb95` |
| `81537b9d8950bcd7b240a4f65b8ff4dfda6db8e2` | `ee79c97a41d6ad0295dfcc32aff805daa6042768` |
| `69561adc276adbd2eb83bb7e05752ed4af098005` | `c499418a39a9ffb19820efdcd96686fd02ae91d6` |
| `7ae99650714cd5a83e171d094ab8e4055b063628` | `4d30c423e2da5776ef742f1bc14c7ec84fd23705` |
| `d17ca3c32423bad0384229e97b729de6f06d01d6` | `c0215a278f86b426a0044b3c00997d6fbee57d94` |
| `94fd130b4b642be1f186e22a347de6f549b33f50` | `e634f5e0765dd94a3273b450e379bf5b5d23cd61` |
| `f60d7a398f73b6607242d982066e1020db4ca7cd` | `cc8b26d5659bba1b7a87c95f17ff6dd06c0c570a` |
| `77e7bb12d29adfcfd87335ce8fab5583f9750baa` | `0a23839ca24ea4629afe3127ddadf78e13b68f22` |
| `ed597992d1c0fca989614e1eead2022fd0026124` | `55d33e283113a3b92389e57395a22150f750477f` |

Refactor F recount at tree `aa9f1e9`: 44 files >800
lines (server 15, web 21, core 3, translator 3,
providers 2) = 42 split candidates + 2 provenance
exceptions (`pricing/tables.rs`, `shared/lib/models.ts`);
candidate set and slice mapping unchanged from plan.
F1 starts only after device PASS on rewritten head
`55d33e2` and Pax re-gate of the recount on that head.

## Caveman lite/full/ultra-only divergence (Jayden 2026-12-25)

Supersedes the T1a wenyan/Indonesian prompt parity below.
Jayden final spec: original caveman prompts verbatim,
selector lite/full/ultra only, no language choice or
custom-language system prompt. Classification: wenyan
levels are original caveman (Classical Chinese), removed
by Jayden's lite/full/ultra-only choice — not an
English-only rule; the Bahasa Indonesia `id` trio and
the System Prompt Language selector were Go-local
custom-language additions, removed. The lite/full/ultra
prompt assets are unchanged verbatim, including
"Preserve the user's dominant language: user wrote
Vietnamese, reply Vietnamese; user wrote English, reply
English" — no "always reply in English" rewrite.
Indonesian patterns in caveman input compression are
retained untouched. Prompt asset SHA-256 fixtures:
lite `0a4dda56e27ea429b3fcfd7a45d9881bf3457b80f81f59bf982b068b0c7a4e8b`,
full `450df384cdbd6d083acd15be5ee215d66d47c8f839ef7ebb8d1e20a85171d3be`,
ultra `aebcba8943229228ffeaca8badad23c7b8833bafb36109c956119174f43900bb`.
Landed: Token Saver language selector + wenyan level
pills removed; backend prompt selection is
lite/full/ultra only (`caveman_prompt_with_lang` and the
six wenyan/ID prompt constants deleted; the six asset
files are unreferenced until the delete-capable pass);
stored flat/nested/scope `wenyan*` levels heal to `full`
on load; `cavemanLevel: wenyan*` writes store `full`;
`cavemanLanguage` writes are tolerated but normalized
away (never stored, legacy value dropped on next
settings write, never echoed); caveman/test ignores a
legacy `language` field and previews the selected
lite/full/ultra prompt. Old-payload fixture:
`caveman_wenyan_level_heals_to_full_flat_and_nested` +
`caveman_levels_round_trip_put_restart` (seeded
wenyan-ultra + `cavemanLanguage:"id"`, writes carry
`cavemanLanguage:"id"`, restart reads `full`/lite/ultra
exact and no language key). Apply Recommended unchanged
(RTK + Caveman + ADHD full).

## Refactor F ledger — complete (F1–F24b, 2026-12-25/26)

Goal: every hand-written source file ≤800 lines, split
into senior domain folders (short filenames, wiring-only
`mod.rs`/barrels, tests beside domain), moves verbatim
with every non-move enumerated per slice, API/routes/
config/serialized shapes identical, zero new warning
suppressions (Jayden 2026-12-25: fix warnings at root,
never silence them). Recount at rewritten tree `aa9f1e9`:
44 files >800 = 42 split candidates + 2 provenance
exceptions below. One subagent per slice, Pax gate per
slice, connector snapshot + per-path delete landing,
final tree verified exact per slice. RTK R0–R9, warning
slices W1/W2/W13a–d/W3, and the EPIPE fix interleaved;
their ledgers live in `docs/rtk/` and the changelog.

| Slice | Final landed | Split |
| --- | --- | --- |
| F1 | `6c549d2` | web api types + cli + combos types |
| F2 | `ccf1f1b` | core pricing + pricing/synced |
| F3 | `d7ea547` | server catalog + failover + hooks |
| F4 | `d2739ee` | tokensaver + sync/models |
| F5 | `d1c494e` | forward/executor |
| F6 | `de357f7` | dashboard models + api |
| F7 | `6fc112f` | dashboard usage |
| F8 | `e878040` | dashboard writes |
| F9 | `34fc1eb` | dashboard stub |
| F10 | `3084637` | 5 web views (analytics/cli-tools/combos) |
| F11 | `a0843ad` | web keys/security/media views |
| F12 | `c1c619b` | TunnelSection + AddConnectionModal |
| F13 | `e61b350` | ProviderConnectionsCard + OAuth modal |
| F14 | `f5cc6a1` | profile + proxy-pools + quota views |
| F15 | `421c5ec` | ProviderModelsSection |
| F16 | `23eef0b` | translator anthropic |
| F17 | `b80766d` | translator responses |
| F18 | `a4f04e7` | translator stream (chunk/fuzz byte-equivalence gate) |
| F19 | `c0d2c91` | zen identity (fingerprint diff empty) |
| F20 | `e18865f` | zen transform (33,323-byte fixture capture identical) |
| F21 | closed | `rtk.rs` deleted by RTK R6 (`c952d8f`, + 68 legacy JSON filters); no split needed |
| F22 | `59b5ecc` | auth (Argon2id/session/CSRF/backoff/bind exact) |
| EPIPE | `9fec9d1` | CLI broken pipe exits 0, no panic (device-found `doctor \| head`) |
| F23 | `bc6cfe3` | keys (hash-at-rest/0600/fail-closed/governance exact) |
| F24 | `d11a7a7` | activity (SQLite/JSONL/prune/corrupt exact) |
| F24b | `e55e3a3` | rtk custom trust `mod.rs` 823 regrowth split |
| F25 | this entry | ledger + final recount |

Final >800 recount (crates + `web/src`, `.rs`/`.ts`/
`.svelte`, `wc -l`): only the 2 provenance exceptions —

- `web/src/shared/lib/models.ts` 9,096 — auto-generated
  upstream registry literal, no generator in
  `web/scripts`. Sunset: first of custom-providers
  touching the registry / sync change / upstream
  re-sync / v0.1.0 gate → build a generator (pinned
  snapshot + header commit, helpers extracted in the
  same change) or explicitly re-approve a new trigger.
- `crates/router-core/src/pricing/tables.rs` 1,906 —
  generated from 9router-go tables @ `82f140b` ←
  decolua pricing.js; regenerate by re-porting the Go
  pin, never hand-edit. Sunset when a committed
  generator reproduces it byte-identically (its
  `unreadable_literal` allow goes with it).

Gate state at F24b tree `593aae4`: cargo workspace
**430 passed** (425 + 5 EPIPE regression tests),
clippy workspace all-targets pedantic `-D warnings`
clean, `cargo fmt --check` clean, rustdoc clean under
`-D warnings`, workspace clippy allow exceptions **0**
(`module_name_repetitions = "warn"` enforced), web
suppressions **0**, svelte-check 0/0.

Suppression recount at the same tree (method: every
`#[allow(...)]`/`#![allow(...)]` attribute in
`crates/**/*.rs`, counting each named lint as one
instance; `#[expect]` counted separately = 0; web =
`eslint-disable`/`svelte-ignore`/`ts-ignore`/
`ts-expect-error`/`oxlint-disable` in `web/src` = 0):
Rust **143 instances / 140 sites / 86 files** —
too_many_lines 61, cast_possible_truncation 26,
cast_precision_loss 26, result_large_err 13,
too_many_arguments 8, struct_excessive_bools 7,
cast_sign_loss 1, unreadable_literal 1 (generated
tables above). None grandfathered: remaining removal
is warning slices W4–W14 (box error payloads, parameter
structs, flag newtypes, Go-parity cast helper, integer
ratios, remaining too_many_lines), each root-fixed
with zero new suppressions.

Warning slices since: W4 boxed large error payloads
(result_large_err 13 → 0), W5 parameter structs
(too_many_arguments 8 → 0), W6 flag newtypes
(struct_excessive_bools 7 → 0), W7 central
`router-core::convert` float→int helpers
(cast_possible_truncation 26 + cast_sign_loss 1 → 0;
Go-indefinite vs Rust-saturating semantics preserved
per site, bit-decomposition implementation, no helper
allow). Rust suppressions now **88 instances**:
too_many_lines 61, cast_precision_loss 26,
unreadable_literal 1. Cargo **434 passed**
(430 + 4 conversion edge tests).

Device: F18–F20 batch ALL PASS on device at `e18865f`
(2026-12-26: health, models 24, Zen chat non-stream +
stream, `/v1/messages` + `/v1/responses` stream events,
tool-alias caller name, 5 repeat calls no stuck 429,
no secret echo; sync Zen 9 / Kilo 15). That run also
found the EPIPE panic fixed in `9fec9d1`. Final device
batch for F22–F24b + EPIPE (auth/keys/activity/trust
legs + `doctor | head` clean) is pending Jayden's run;
Refactor F is not device-closed until it passes.

## Unit ledger

| Unit | Source | Status | Gate evidence |
| --- | --- | --- | --- |
| Bun TLS fingerprint client | spike vs Bun capture | done (pre-repo) | Local `ClientHello` capture: JA4 `t13d1713h1`, JA3 `1523504b38f0fae0d881d4b6554aac1b`, 17 ciphers / 13 extensions exact. Device-verified 2026-12-22 (see live gate row). |
| Workspace foundation (config, provider registry, health) | new code, no original behavior | done | `cargo test`, clippy pedantic, `doctor` + `serve`/`/healthz` smoke. |
| Source analysis | [9router-go](https://github.com/luqman-v1/9router-go) @ `82f140b` | done | `rust-anything analyze` 6.3.0: 247,554 lines, 97 units, 17 ready / 80 caution / 0 blocked. Full plan: `porting/analyze-9router-go-2026-12-21.md`. |
| jsonv string core (`AppendString`, `Units`, `SliceText`) | bansos-router-go `internal/jsonv` | **done** | Recorded 208 cases, diff 208/208 exact, gate passed, fuzz 316/316. Landed as `router-translator::json_string`. Rest of jsonv (`Value`/`Parse`) is unbridgeable (unexported fields) and lands as native types with its consumers. |
| Ordered JSON marshal | bansos-router-go `internal/server/ordered.go` | **done** | Recorded 851 cases via exported wrappers in a throwaway bansos copy (`--from-tests` captured 0 — tests call the unexported originals), diff 851/851 exact, gate passed, fuzz 820/820 + 815/815 (valid-body generator) and 1256/1256 (built-in). Landed as `router-translator::ordered` with a native `Value` (byte-exact number literals; `serde_json` normalizes exponents). Typed-fallback HTML escaping and nil slice/map are named gaps there. |
| Zen catalog classification | bansos-router-go `internal/upstreams` | **done** | Recorded 1022 cases via exported wrappers in a throwaway bansos copy (`--from-tests` captured 0), diff 1022/1022 exact, gate passed, fuzz 990/990 + 991/991 (valid-catalog generator) and 1855/1855 (built-in). Landed as `router-providers::zen_catalog` over the native `router-translator::value` (jsonv shape: `undefined`, JS coercions, byte-exact literals). HTTP fetch is the executor unit. |
| Zen identity/headers | bansos-router-go `internal/upstreams` | **done** | Recorded 1648 cases via state-injecting wrappers in a throwaway bansos copy (`--from-tests` captured 0; minted values normalized to placeholders), diff 1648/1648 exact, gate passed, fuzz 840/840 + 845/845 (valid-state generator) and 3530/3530 (built-in). Landed as `router-providers::zen_identity`. Local OpenCode SQLite reader is a later unit (identity injected). |
| Zen transforms | bansos-router-go `internal/upstreams` + `internal/protocols` bridge | **done** | Recorded 891 cases via wrappers in a throwaway bansos copy (`--from-tests` captured 0), diff 891/891 exact, gate passed, fuzz 603/603 + 600/600 (valid-body generator) and 1660/1660 (built-in). Landed as `router-providers::zen_transform`. |
| Zen executor | bansos-router-go `internal/server` + `internal/upstreams` | **done** | Recorded 912 cases via wrappers in a throwaway bansos copy (catalog fetch against local test servers; `--from-tests` captured 0; re-recorded 2026-12-22 with the real responses-wire outbound), diff 912/912 exact, gate passed, fuzz 306/306 + 303/303 (valid-body generator) and 1566/1566 (built-in). Landed as `router-providers::zen_executor` with async 429 rotation driver. |
| Live gate + device A/B | — | **done — device PASS 2026-12-22** | Zen lane wired into `router-server` (`/v1/models`, `/v1/chat/completions`, `start --bg`/`stop`/`status`). Termux build (NDK + libclang + NDK static libc++, `docs/DEVICE-AB.md`) and probe on device: catalog live, chat `big-pickle` 200 streaming, rotations=0 — gate accepts the Rust lane. |
| Kilo free lane | bansos-router-go `internal/upstreams` | **done** | Recorded 1581 cases via wrappers in a throwaway bansos copy (catalog fetch against local test server, pace categorical; `--from-tests` captured 0), diff 1581/1581 exact, gate passed, fuzz 236/236 + 236/236 (valid-shape generator) and 2395/2395 (built-in). Landed as `router-providers::kilo`, wired into `router-server` (merged catalog, paced chat). Sandbox + device probe 2026-12-22: 15 Kilo models live merged with Zen (25 total), `kilo-auto/free` chat 200 on both. |
| Translator A: responses encode/decode (non-stream) | bansos-router-go `internal/protocols` | **done** | Recorded 1893 cases via wrappers in a throwaway bansos copy (`--from-tests` captured 0; minted ids/timestamps normalized to placeholders), diff 1893/1893 exact, gate passed, fuzz 1454/1454 + 1450/1450 (valid-shape generator) and 2876/2876 (built-in). Landed as `router-translator::responses` (`ChatToResponsesBody`, `ResponsesToChatJson`, `RenderResponse`, `ExtractReasoningText`, `SanitizeChatBody`, `ParseChatTurn`, `ParseResponsesTurn`, `ToChatResponse`), wired into zen-executor responses-wire outbound. No live model carries `wireApi: "responses"` today, so wiring is recording-verified, not live-probed. |
| Translator B: stream + Anthropic | bansos-router-go `internal/protocols` | **done** | Recorded 3223 cases via wrappers in a throwaway bansos copy (`--from-tests` captured 0; stateful encoders driven by op/frame sequences, minted ids/timestamps normalized to placeholders preserving distinctness), diff 3223/3223 exact, gate passed, fuzz 170/170 + 158/158 (valid-shape generator) and 4685/4685 (built-in). Landed as `router-translator::{anthropic, caller_tools, stream}` (`AnthropicEncoder`, `ResponsesEncoder`, `ChatStreamDecoder`, `ChatToolCallFilter`, `CallerTools` bridging, Anthropic conversion, SSE helpers), wired into `router-server`: responses-wire reply decode (JSON + SSE), injected-tool-call filter on streamed chat, forced-stream fold for non-stream chat, and `POST /v1/messages` (message JSON + encoder SSE). Sandbox + device probe 2026-12-22: `/v1/messages` non-stream 200 `pong` + streaming `message_start`/`thinking_delta`, chat non-stream folded 200, chat stream `[DONE]`. No live model carries `wireApi: "responses"`, so responses-wire decode is recording-verified, not live-probed; wiring is buffered-whole-body, not incremental. |
| `/v1/responses` endpoint | bansos-router-go `internal/server` | **done** | Recorded 653 cases via wrappers in a throwaway bansos copy (inline lowering mechanically extracted, byte-identical block; `--from-tests` captured 0), diff 653/653 exact, gate passed, fuzz 253/253 + 253/253 (valid-shape generator) and 842/842 (built-in). Landed as `router-translator::responses_endpoint` (turn lowering, `sseErrorMessage`, `errBody`), wired into `router-server` (`POST /v1/responses` + `/responses`, Zen/Kilo resolution, `RenderResponse` non-stream, Responses-encoder SSE stream, forward-error shape). Sandbox + device probe 2026-12-22: `big-pickle` + `kilo-auto/free` non-stream 200 `pong`, Kilo stream `response.created` events; Zen stream hit sandbox quota 429 (error shape verified). Buffered whole-body, not incremental. |
| Storage/config foundation | bansos-router-go `internal/config` + `internal/routing` + `internal/plugins` (normalize) + `internal/security` (`NormalizeConfig`) + `internal/state` | **done** | Recorded 2441 cases via state-injecting wrappers in a throwaway bansos copy (file contents/env injected, temp paths/pids normalized; `--from-tests` captured 0), diff 2441/2441 exact, gate passed, fuzz 172/172 + 177/177 (valid-shape generator) and 3630/3630 (built-in). Landed as `router-core::config_store`, wired: `<data_dir>/config.json` load (env/`--port` win, file bind/port only when explicitly set, zero-config 127.0.0.1:20128 unchanged), doctor summary + warnings, `/api/providers` config summary (Kilo key never exposed), combos listed as `combo/<name>` in `/v1/models`, Kilo key/models env-then-file. Sandbox probe 2026-12-22: config with combo+retry, `start --bg` alt port, doctor/models/providers reflect it, chat 200. Gaps at landing: combo failover execution + retry enforcement (done next unit), security/plugin enforcement, `RunningDaemonUrl`, plugins `Apply`/RTK. |
| Combo failover + retry enforcement | bansos-router-go `internal/server` + `internal/catalog` | **done** | Recorded 3055 cases via state-injecting wrappers in a throwaway bansos copy (inline retry/transient/envelope blocks copied in logic, cooldown timing categorical ceil-seconds; `--from-tests` captured 0), diff 3055/3055 exact, gate passed, fuzz 219/219 + 219/219 (valid-shape generator) and 2389/2389 + 2400/2400 (built-in). Landed as `router-server::failover` + attempt driver in the forward path (combo order, closest-shape pick, same-model backoff within stored retry budget, cooldown parks, capability pre-check, envelope/stream-error failover, security gates), wired for chat/messages/responses. Sandbox probe 2026-12-22: `combo/fast` Zen 429 after 3 rotations failed over to Kilo 200, `combo/kilo-first` messages 200, broken combo 400 with bansos message. Device probe same day: `combo/fast` listed + chat 200 via big-pickle. Gaps: Zen rotation budget per attempt not shared, buffered peek, plugins/security-scan/relay enforcement. |
| Dashboard READ APIs + activity | bansos-router-go `internal/server` + `internal/activity` | **done** | Recorded 3713 cases via state-injecting wrappers in a throwaway bansos copy (config/catalog/relay/log/activity injected, paths normalized; `--from-tests` captured 0), diff 3713/3713 exact, gate passed, fuzz 204/204 + 201/201 (valid-shape generator) and 4054/4054 + 4057/4057 (built-in). Landed as `router-server::{dashboard,activity}`, wired: `GET /health`, `/bansos-go/status|config|logs|doctor|relay|usage|events` (config/logs/doctor loopback-only, exact 403 message; `settingsView` carries no key material), activity recording on completed/error forwards persisted as month JSONL + day rollups. Sandbox probe 2026-12-22: all endpoints 200, combo config visible, chat 429 recorded in usage/events, synthetic key in no output. Device probe same day: all 8 read endpoints 200 on Termux, `big-pickle` chat 200 `pong` recorded in usage (1 ok, 465 in / 28 out) and events. Deferred: backup (exports saved config incl. possible keys — not ported), adapters/autostart, doctor update/harnesses (lite: `update: null`, `harnesses: []`), all write endpoints + UI bundle.  Routes removed 2026-12-22 with the actix migration (activity store kept). |
| Dashboard UI vendor + embed (unit 1) | 9router-go `web/` + `web/embed.go` | **done** | Svelte dashboard vendored at upstream `82f140b`, pruned to Zen/Kilo scope (forced-hidden tabs: quota/cli-tools/chaos/jailbreak/plans/media×7/proxy-pools/skills; provider artwork 202→6 files), built with Bun + Vite+ (`vp` 1.11.1, deps re-resolved latest 2026-12-22, `tsc -b` clean, precompress kept). `web/dist` never committed: CI/release build it before `cargo build`; `router-server/build.rs` embeds it when present, placeholder page otherwise (fresh-clone/device builds unaffected). Serving mirrors `embed.go`: SPA fallback, immutable `assets/`, no-cache entry/`sw.js`, `.br`/`.gz` negotiation, provider png→svg fallback, range support. Auth off (`requireLogin: false` boot endpoints). Device PASS 2026-12-22 (Termux: `/dashboard`, deep link, `/combos`, boot APIs, `/health` all 200, 9.8MB binary). Warnings/optimization pass same day: all 285 Svelte compiler warnings + chunk-size warning + 27 lint warnings fixed at root (zero `svelte-ignore`); tab views lazy-loaded, hidden tabs out of the bundle (entry JS 1864→303kB raw, 357→72kB brotli; dist 3616→3057kB); full vp toolchain (`vp lint/fmt/check/test`, type-aware lint, tests migrated to `vite-plus/test`: 110 files, 1298 passed/16 skipped); Rust release profile fat LTO + panic=abort + strip (binary 10918→~9200kB with dashboard). Gaps: core `/api/*` reads/writes behind the pages are the next units; `/bansos-go/*` reads stay until `/api` parity + device PASS, then removed. |
| Dashboard core `/api` reads | 9router-go `internal/handlers` dashboard routes + `internal/providers` registry | **done** | Recorded 2912 cases via same-package wrappers in a throwaway 9router-go copy (sanitizeSettings + sub-sanitizers, sanitizeProviderConnection, catalog meta/constants, combo strategy/marshal, providers/client helpers, suggested-models filters, empty shapes; `--from-tests` n/a, synthetic state, far dates for time-dependence), diff 2912/2912 exact, gate passed, fuzz 283/283 + 285/285 (generator) and 1924/1924 + 1929/1929 (built-in). Landed as `router-server::dashboard_api`: `GET /api/settings` (config.json raw passthrough sanitized, secrets incl. Kilo/local-upstream keys stripped, plugin toggles/levels overlaid, auth off), `/api/connections` (synthetic OpenCode Free + Kilo Code through the sanitizer port, enabledModels from catalog, no key material), `/api/providers/catalog` (free section, opencode registry-verbatim, kilocode adapted category=free/noAuth), `/api/providers/client`, `/api/providers/suggested-models` (exact two-URL allowlist, recorded filters, failure = `{data:[]}`), `/api/combos` (id=name, models JSON-string, strategy resolution), `/api/provider-nodes`/`keys`/`notifications` empty shapes, `/api/version`, `/api/health`. `/api/providers` kept, local-upstream key leak fixed. Sandbox probe 2026-12-22: boot call set all 200 with/without config.json, synthetic keys in no response. Device PASS same day (Termux: all core endpoints + dashboard 200, OpenCode Free/Kilo connections + combo `fast` listed, version os=android arch=arm64, 8.4MB binary). Gaps: `/api/monitoring` not called by visible UI (skipped), writes/auth/keys enforcement deferred, Kilo enabledModels empty until catalog fetch. |
| Dashboard usage/models `/api` reads | 9router-go `internal/handlers` usage + models routes | **done** | Recorded 2498 cases in two halves via throwaway-copy wrappers (usage 1685: real handlers over temp-SQLite seeded as Go writers write, period/bucket resolvers, stream payload, cache/compression empty shapes; models 813: real handlers over temp-DB, breakers, console log shaping), diff exact both, gates passed, fuzz usage 231+230 generator / 710+703 built-in, models 142+141 generator / 748+761 built-in (deep-mutation remainder documented). Landed as `router-server::{dashboard_usage,dashboard_models}` + SSE transports: usage stats/chart/dashboard/request-details(+id)/api-keys-empty/connection/stream, cache+compression empty states, models inventory/routable/list/meta/disabled/alias/custom/deprecations/health/caps/route-check, console-logs(+level/stream), model-breakers from cooldowns. Cost 0 (free lanes), no key material. Sandbox probe 2026-12-22: seeded multi-day activity, stats/chart arithmetic exact, detail roundtrip + 404 shape, both SSE first frames, inventory combos+opencode+kilocode. Device PASS same day (Termux: all 16 probed endpoints 200, chat pong, stats today 2 req/0 err/926 prompt/83 completion/cost 0, inventory combo `fast` + OpenCode Free models). Gaps: writes (settings/combos/disabled/alias/custom/health/breaker-reset/cache-clear/console level+clear), meta latency zeros, breaker counters, disabled/alias/custom/deprecation stores are config-field reads until writes land. |
| Dashboard writes | 9router-go `internal/handlers` dashboard routes | **done** | Recorded 134 cases via a state-injecting wrapper in a throwaway 9router-go copy (real handlers over temp-SQLite seeded from the raw config map, state snapshot back into the same map; minted combo UUID normalized to the name, settings success body normalized to the core placeholder), diff 134/134 exact, gate behavior/recording/tests/clippy pass with only the size heuristic failing (2300-line port vs the 403-line recording wrapper; the Go handlers it records are not counted in the unit), fuzz seeds 7/42 deep-mutation remainder is seed-state normalization artifacts, evidence kept local only (`porting/units` stays deleted). Landed as framework-thin `router-server::dashboard_writes` pure cores (request + raw map -> status/body/new raw map) with axum only at the edge: settings PUT/PATCH merge over `config.json` (protected keys, sessionTimeout/providerThinking/hooks/numeric validation, blank-secret preservation, plugin toggles mapped into raw `plugins`, secrets stored never echoed), combos POST/PUT/DELETE + smart preview/load/reconcile (strategy in `comboStrategies` with Go's mirror, kind/customPrompt/matchRules/fallbackStatusCodes in raw `comboMeta`, alias/name 409 guards), models custom single+bulk/delete, provider-models delete, disabled PUT, auto-disable, health PUT (canonical five fields), alias PUT/DELETE, cache + cache-entry DELETE (empty-cache counts; no semantic cache here), model-breaker reset one/all over failover cooldowns, console level PUT + clear DELETE (SSE clear frame), playground chat (validation + rebuild, forwarded through the chat/combo machinery, verbatim reply), system restart (Go validation, real re-exec of the current binary after the response). Writes persist atomically (0600) and swap the live stored config, so combos/settings apply without restart. Sandbox probe 2026-12-22: settings/combo/disabled/alias/custom/health/breaker/cache/console writes 200 and persisted, synthetic key in no response, `combo/fast` listed live, playground forwarded (Kilo sandbox-quota 429 verbatim), restart re-exec same pid answering after. Device PASS 2026-12-22 ~17:16 WIB (Termux fresh clone + vite-plus-termux web build + ndk-cxx link recipe: settings theme write, combo create/list/delete, disabled write, playground stream chunk via combo, restart success + healthz ok after, dashboard 200). Gaps: keys CRUD/enforcement excluded (undecided; `/api/keys` read unchanged), password change refused while auth is off, SSO lockout gate not enforced, smart-rule candidate set is the bare catalog ids (Go claims from connection catalogs), combo id is the name, empty-models combos do not survive stored-config normalization, console level is runtime state (not persisted, tracing filter unchanged). |
| Actix-web migration + `/bansos-go/*` removal | — | **done** | Jayden 2026-12-22: axum -> actix-web 4.24.2 (latest crates.io, default-features off: no macros/compression/cookies/ws/http2), ALL routes (/v1/* incl. streaming, /api/* reads/writes/SSE, dashboard SPA embed, /health, /healthz); axum/tower-http/hyper gone from the tree (`cargo tree` verified; tower remains only as a wreq client transitive). Parity: trailing-slash variants, 2MiB body cap (413), HEAD on GET routes, 405 method mismatch, bare 404, SSE headers/frames, br/gz + range + immutable/no-cache asset policy, restart real re-exec, tracing middleware (no CORS layer existed, none added). Two workers (phone gateway; shared `Arc` state), shutdown_timeout 2s so `stop` reports within its 3s wait. `/bansos-go/*` reads deleted in the same unit (dashboard uses /api/* only; activity store/recording kept) and now 404. Tests 119 passed (4 bansos-view tests removed with the views), fmt/clippy `-D warnings` clean, sandbox probe: every route family 200, bansos 404, SSE first frames, chat stream shape (sandbox quota 429 verbatim), restart same pid, stop 0.3s. Binary 9,976,976 -> 10,481,776 bytes (+5.1%, same profile, dashboard embedded). Device PASS 2026-12-22 ~18:00 WIB (Termux bionic build ok: healthz ok, bansos 404, combos listed, usage SSE frame, big-pickle streaming chunk, dashboard 200, restart success + healthz ok after). |
| Stub sweep | 9router-go `internal/handlers` remaining dashboard routes | **done** | Recorded 635 cases (224 hand inputs, 19 ops) via state-injecting wrapper in a throwaway 9router-go copy (real handlers, synthetic opencode/kilocode rows), diff 619/635 exact with 16 documented remainder (keyless-lane secret refusals, unknown-connection 501 vs Go 404, Rust-only backup sections, media-kind gap, zip wording, alias canonicalization outside oc/kc), gate pass except size heuristic (same wrapper-count artifact as writes), fuzz seed 7 313/338 + seed 42 312/348 (remainder wrapper/seed-state artifacts + known remainder), evidence local only. Pure cores in `router-server::dashboard_stub` (dispatcher ops in `apply_write_json` for recording) + thin actix handlers: synthetic connection update/reorder/test (`connectionState` raw, list order by priority; custom/key providers explicit 501 named gap, `providers/validate` Go/UI `supported:false` refusal), provider-node validate/availability (SSRF/metadata/private guards, DNS-rebinding resolve check, `GET {baseUrl}/models` probe only — no chat/embeddings fallback, no loopback-caller bypass while auth is off; CRUD/limits/quota 501 gap), provider header overrides (Go validation, raw `providerOverrides`; applied to Kilo upstream only — Zen must not apply, exact Bun identity/fingerprint), per-model caps overrides (sparse validation, raw `modelCapsOverrides`, merged into `/api/models/caps`), model + combo test probes through the chat machinery (media kinds Go-shaped `ok:false` gap), catalog sync/live-refresh force-refresh with deprecation revival, notifications store + actions, jailbreak model catalog (catalog/combos only, no jailbreak features), proxy-pools empty shape (writes 501 gap), version check (allowlisted GitHub latest-release, failure = `hasUpdate:false` + note) + embedded changelog (update/shutdown 501 gap), settings database stats/prune/prune-usage/vacuum over config+activity files (vacuum honest no-op, no SQLite), backup export/import JSON (secrets stripped, key/proxy/node sections ignored-with-report, zip refused), currency refresh (Go allowlist, honest 502), logo upload/serve (`data_dir/uploads/logo.<ext>`, settings clear removes the file), tunnel/tailscale disabled status shapes (writes 501 gap; stored tunnel tokens never echoed while auth is off). Console level stays runtime-only (Go parity); password/SSO refusal wording unchanged in substance. Tests 130 passed, fmt/clippy `-D warnings` clean, sandbox probe 56/56 (every new route, refusals, secret absent from responses/export, persistence across restart); binary 10,481,776 -> 10,960,752 bytes (+4.6%, dashboard embedded). Device PASS 2026-12-22 ~20:00 WIB at `e5600f9` (after the two fixes below): connections list, live Zen catalog sync (`synced=1`, 26 models), database stats, honest version check, tunnel status, healthz, dashboard 200, Kilo toggle off/on, model test `oc/big-pickle` ok. Next: plugins/security from 9router-go tokensaver; keys CRUD/enforcement still Jayden's pending decision. |
| Stub sweep device-probe fixes | 9router-go `connections_update.go` + media `model_test_ping.go`/`model_test_verdict.go` | **done** | Device probe 2026-12-22 ~19:13 WIB at `ed4debc`: most PASS (healthz, connections, live Zen catalog sync 26 models, database stats, version check, tunnel status, dashboard 200); two failures reproduced locally and fixed. (1) Connection toggle: vendored UI sends numeric `isActive: 1/0` (list emits 1/0) but the update core parsed bool only (Go handler parity — Go has the same mismatch), so `{"isActive":0}` answered `isActive:true` and persisted nothing. Flag parsing now accepts bool/number/`"true"/"1"/"false"/"0"` (Go `parseMediaBool` shapes) for isActive/mediaEnabled/isMediaActive/ignoreRateLimit/allowPrivateNetworking, in the update core, stored-state read, and list reflection. (2) Model test: probe judged the raw upstream body, but Zen forces SSE even for `stream:false`, so a healthy model read as `HTTP 200: empty reply`. Probe now folds through `transform_chat_reply` (the reply a chat client sees, Go dispatchProbe parity) and judges with Go `chatVerdict`: error envelope, provider status, no-choices message, reasoning-only length-limited pass with note. Regression tests: numeric/string toggle + media flags, folded-SSE verdict, reasoning-only, empty/envelope/HTTP failure shapes. Tests 132 passed, fmt/clippy `-D warnings` clean. Sandbox probe: toggle off -> list `kilocode 0` -> restart -> still 0 -> on `true`; live `POST /api/models/test {"model":"oc/big-pickle"}` -> `{"ok":true,"status":200}` in 4.7s. Device PASS 2026-12-22 ~20:00 WIB: toggle off `{"isActive":0}` -> `isActive:false`, list `kilocode isActive:0` disabled, toggle on `true`; model test `oc/big-pickle` first attempt honest 502 upstream Connect failure (29.5s), second `{"ok":true,"latencyMs":12830,"status":200}`; healthz ok, dashboard 200 both attempts. Recipe lesson: `stop` needs the same `ROUTER_DATA_DIR` env as `start --bg` or the pid file is not found, the old binary keeps running, and `cp` over it hits `Text file busy` (see `docs/DEVICE-AB.md`). |
| Default data dir `~/.9router-rs` | — (own config, zero-config rule) | **done** | Device probe 2026-12-22 ~19:58 WIB: `stop` without the `ROUTER_DATA_DIR` used at `start --bg` missed the pid file (default was relative `./data`, recipes set `$HOME/.9router-rs`), old binary kept running, `cp` over it hit `Text file busy`. Default is now `~/.9router-rs` (`./data` only when `HOME` unset/empty); `ROUTER_DATA_DIR` still wins; Dockerfile already pins its own dir. Jayden approved 2026-12-22. Gates: fmt `--check`, clippy workspace `--all-targets -D warnings` clean, tests 133 passed (incl. new `default_data_dir_is_home_dotdir`). Sandbox probe with temp `HOME` and no `ROUTER_DATA_DIR`: doctor `data dir: <home>/.9router-rs`, `start --bg`/`status` agree on pid, `/healthz` ok, `stop` (no env) stopped it, status not running, port closed; `ROUTER_DATA_DIR` override doctor-verified. Device recipes drop the env (see `docs/DEVICE-AB.md`); `ROUTER_PORT=20129` still explicit until a default-port decision. State in a literal `./data` (sandbox only) needs `ROUTER_DATA_DIR` pointed at it. |
| Cross-compile delivery (Android arm64) | — (build/delivery, no ported behavior) | **done — device PASS 2026-12-22 ~20:50 WIB** | Entry-level device compile replaced by cross-compile: sandbox (x86_64) builds `aarch64-linux-android` with NDK r27c API 21, web dist rebuilt with plain Bun + vite-plus (20s warm), `cargo build --release --target aarch64-linux-android -p router-cli` cold 7m20s, one-crate-change incremental 2m01s, no-op 5s. Binary 10,313,360 bytes stripped, ELF64 AArch64 PIE, interpreter `/system/bin/linker64`, NEEDED only `libdl.so`/`libm.so`/`libc.so` (no `libc++_shared`, no Termux libs). SHA256 `34be0075efb182da474f6c54bbc7137fae60b1cf7681a9e25600daeb76876d6f` at head `25adf47`, published via chat (separate channel from the download link). Device PASS: sha256 verified on device, `doctor` clean (fingerprint ok, JA4 `t13d1713h1`, config loaded, combo `fast`), env-free `stop`/`start --bg` (only `ROUTER_PORT=20129`), `/healthz` ok, dashboard 200, model test `oc/big-pickle` `ok:true`. Gotchas (bite CI too): do NOT set `CC`/`CXX` — `btls-sys` presets `CMAKE_C_COMPILER` from them and breaks its NDK toolchain-file configure (`FindThreads`); `-L` must point at an isolated dir containing only `libc++_static.a`/`libc++abi.a` — sysroot lib dir makes `-lc` resolve to static `libc.a` (undefined `pthread_atfork`). Provenance rules (Pax critique 2026-12-22): sandbox binary is weakest provenance for a credential-holding binary — minimum SHA-256 via a separate channel (done), ideally CI artifact attestation (Sigstore) tying binary to repo+commit+workflow; actions pinned by SHA, NDK exact, `cargo build --locked`, pinned toolchains, no cache; "repeatable", not "reproducible", until two clean builds hash-identical; stripped binary, symbols separate artifact if ever needed; keep known-good binary for rollback. CI path prepared as manual-dispatch `android-artifact.yml` (Jayden commits workflows); sandbox cross-compile stays the per-unit fast path. |
| Bansos-leftover audit + `/health` alignment | 9router-go `internal/handlers/router.go` healthH + `internal/healthz/stall.go` @ `82f140b`; decolua/9router @ `44e0aa4` (no `/health` route — Go/UI contract wins) | **done** | Jayden rule restated 2026-12-22: bansos improved logic is used for Zen/Kilo only, everything else from 9router-go/9router. Audit of 72 crate + 41 docs bansos lines. (a) Zen/Kilo intended, kept: zen catalog/identity/transform/executor, kilo lane, `mcp__bansos__` Zen gate-safe alias, Kilo UA. (b) Violations fixed: `/health` bansos `handleHealth` payload (`catalogReady/modelCount/relay/security/uptimeSeconds`) replaced by 9router-go `HealthBody` `{"status":"ok","stall":{"count":N,"maxMs":M}}` + CORS headers + OPTIONS 204, POST/PUT now 405; `/api/health` same handler; stall recorder ported (1s ticker drift, threshold env `9ROUTER_HEALTHZ_STALL_THRESHOLD_MS` default 5000, 0 disables) so counters are measured, not fake zeros; user error pointed at `~/.bansos/config.json` -> `~/.9router-rs/config.json`; dead recorded `$BANSOS_DIR`/`~/.bansos`/`bansosd.log` helpers removed; `x-bansos-retryable` -> `x-9router-retryable` outbound, inbound `x-9router-client`/`x-9router-no-failover` primary with bansos spellings kept as compat aliases. `/healthz` kept as own liveness (neither source; Go 404s it) for device probes, documented as own code. Named gap: draining 503 (no drain mark; stop is SIGTERM/2s). rust-anything: recorded 9 cases from real `SetupServerRouter` health routes in a throwaway 9router-go copy (temp-DB repo), diff 9/9 exact, gate passed; fuzz mismatches are wrapper `httptest.NewRequest` panics on invalid method/path inputs, not health behavior. Evidence local only. (c) Docs/ledger/changelog bansos mentions are accurate unit history, kept; README credits already scope bansos to Zen/Kilo. (d) Pre-correction inherited, deferred as own units with Pax critique: translator (responses/anthropic/stream/caller-tools/jsonv/ordered), config shape/normalize, combo failover/retry, activity store format — device-verified and config-compat-bound (Jayden's existing `config.json`/activity files); re-sourcing each from 9router-go is a recorded unit, not a rename. |

| TR0 translator dead-surface + Zen scope | drop/scope (no ported behavior) | **done** | Caller-tools bridging + injected-tool filter scoped to Zen attempts only (`zen_caller_tools`, reply source gate in chat/messages/responses transforms); **Kilo behavior change**: Kilo streamed/folded replies keep tool calls untouched (before: filter could drop/bridge them) — before/after fixtures `streamed_chat_reply_filters_injected_tools` (Zen drops) + `streamed_kilo_reply_keeps_tool_calls` (Kilo keeps). Dead surface deleted: `parse_chat_turn`, `read_sse_frames`, `create_sse_frame_splitter_value`, `sse_data`, `sse_done` (+their test asserts). `value`/`json_string`/`ordered` re-scoped as Zen/Kilo infra. No provider wire change: Zen request/fingerprint/429 rotation untouched. Tests 136, fmt/clippy clean. |

| F1 combo execution | Go `resolution.go:85` @`82f140b` | **done** | Lane-scoped `resolve_entry`: `oc/`/`opencode/`/`zen/`→Zen, `kc/`/`kilocode/`/`kilo/`→Kilo, remainder exact/suffix only in lane; bare bansos ids unchanged; mismatched prefixes dropped (no misroute); direct prefixed model ids execute; nested combos flattened depth/cycle-guarded; identity keys canonical `opencode/<id>`/`kilocode/<id>` in queue dedupe/tried/cooling/breaker view+reset (same bare id both lanes no longer collapses); strategy honouring: fallback stored order, round-robin rotates start per request; sticky was the F1 gap (limit already persisted by dashboard writes, ordering not implemented) and is honoured since F1.1 `7a8cf67`. Remaining UI-offered strategies (capacity/smart/fusion/tokenmaxxing/expiry-first/cascade/lkgp/least-used/usage-based/random/strict-random) are accepted+stored by dashboard writes but execute stored order — named gap, driver logs `strategy stored but not honoured; fallback: executing stored order` once per combo+strategy per process with repeat count (Pax critique; per-request flooded logs); fusion/smart execution is its own unit. Evidence shape: rust-anything record 14 hand inputs against real Go `resolveModelEntry` (nil Repo, throwaway copy, evidence local only `~/workspace/scratch-9router-f1`), diff 5 exact canonical + 9 documented divergences (bare-id support, catalog validation vs Go resolve-anything, zen/kilo spellings, in-lane suffix, empty/case) — small-n by design (resolution table, not fuzz surface); outcome fixtures in `failover.rs` tests pin oc/kc execution + strategy order. **Device PASS 2026-12-23 08:19–08:25 WIB at `4845216`**: CI artifact sha256 `466df69d…`, attestation verified on device (gh 2.108.0), `/health` ok. Precision: `combo/fast` members are unprefixed `["big-pickle","kilo-auto/free"]`, strategy `fallback`, chat 200 (`big-pickle`, Pong) — proves fallback combo only, not oc/kc. Direct prefixed ids then probed: `oc/big-pickle` 200 and `kc/kilo-auto/free` 200. Temporary combo `probe-ockc` (`["oc/big-pickle","kc/kilo-auto/free"]`, strategy `round-robin`) chat 200 via oc/`big-pickle`, next chat 200 via kc (Kilo upstream model `upstage/solar-mini-4-5-free`) — oc→kc round-robin rotation device-proven; probe combo deleted (`{"status":"ok","id":"probe-ockc"}`). Sticky remains fixture-only, not device-probed. No provider wire change. |

| C1 config importer | bansos file shape | **done** | Dual-read: canonical `<data_dir>/config.json` wins; absent canonical + `~/.bansos/config.json` present imports canonicalized (known/dashboard keys kept, unknown dropped+logged, security-controlling unknowns kept+flagged), legacy untouched, backup `config.json.bansos-backup` + marker `.bansos-imported`; write path canonical only. Jayden fixture test (combo/fast, port 17070, retry 2/15, body 10485760). Hardened (Pax critique): canonical/backup/marker all 0600, backups numbered never overwritten, marker respected (deleted canonical = deliberate reset, no resurrection), `doctor` prints `legacy: bansos import migrated/not migrated backups N`; retention bound 3 newest backups, older pruned after successful import (credential-bearing, Pax critique). Import store is the canonical `config.json` itself (no separate store); migrated state = marker file. Dual-read removal after Jayden device config confirmed migrated. |

| TR6 Anthropic stream slice + TR7 verdict | Go `response_stream.go`/`response_blocks.go`/`dsml.go`/`sanitize.go` @`82f140b` | **done (bounded)** | Counts up front: recorded **250/250 exact** (52 hand + 200 generator seed 20261223, deduped 252->250; generator `gen_tr6.py` sha256 `1bc91487…`, Python 3.12.3, fresh-seed rotation from 90210/31337) from real Go `TranslateOpenAIToClaudeStreamSession` + `[DONE]` + `EnsureStreamClosed` via projection wrapper in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr6`, local only; minted `msg_`/`call_` ids placeholdered, `dsml-<index>` and `toolu_<sha256>` kept, consecutive flush delta+stop pairs sorted by block index), gate behavior pass 250/250 + cargo **166 tests** (8+25+84+49) in gate report (package-wide ported/size/recording/coverage/error-case/panics checks fail on the other bridged translator exports, out of slice scope; scratch-crate fmt fail is scratch-only, repo fmt clean), fuzz seed 20261224 **196/196** fresh beyond the recorded corpus (caught `null ` args -> `{}`). Overlap accounting: disjoint from prior 233/248/238/348/261/273/233/227 corpora by construction (Anthropic stream chunk-sequence wrapper, different projection/inputs/seed, not re-runs). Hand branches: Read clamp split fragments, `proxy_`/`_ide` uncloak, empty/null/string-unwrap args, multi-tool parallel interleaving, text/thinking before+after tool (fresh block indices, tool blocks stay open), reasoning precedence + content thinking parts, DSML whole/split-tag/prose-before/multiple+structured/incomplete/stray/no-params/full-width bars, held `<` probe finish + no-finish + resolves-plain, usage cache split flat/nested/clamp/creation, trailing-usage deferred terminal + freeze, zero-overwrite ignored, prompt-estimate fallback (no usage and zero-input), finish length/content_filter/function_call/bare tool_calls, no-finish Ensure order (DSML before text stop), id-less registration, args-before-registration, nameless id, foreign-id sha256 sanitize, model echo chunk/empty/seeded, message-id shapes, zero-choice sidecar seeded/unseeded, empty/usage-only stream, truncated-args repair. Landed: buffered tool close (no fragment deltas; one `sanitize_tool_args` delta + stop per visible tool at finish, empty args -> `{}` exactly as Go `sanitizeToolArgs`, first-seen order deterministic vs Go map iteration — recorded improvement, projection sorts pairs); stream DSML (prose streamed until `dsmlAnyOpen`, trailing split-tag probe held via ported `dsmlTagPrefix`/`dsmlStreamSplit`, buffered flush cleaned prose + `dsml-<index>` tool blocks, args unsanitized delta-only-if-nonempty, `stop_reason` from finish_reason only — DSML does not force `tool_use`, Go `claudeStopReason`); usage cache split (`input=prompt-cached` clamp 0, `cache_read_input_tokens`/`cache_creation_input_tokens` only when >0, flat-then-nested cached, positive-only overwrite, terminal frozen once finish+usage known), cost/`cost_details` omitted exactly as non-stream (paid tables named remainder stands), prompt-estimate fallback wired (`set_prompt_estimate`, handler seeds `ceil(len(body)/4)` as Go `chat_messages.go:276`); model echo: seeded construction model wins (Go handler `SeedStreamState` parity), unseeded echoes chunk model else `claude-3-5-sonnet`, `start()` defers when unseeded; message id Go `chatcmpl-` strip/mint; reasoning precedence + array-content text join reuse the TR3 helpers; sanitize first-value parse (Go json/v2 map unmarshal ignores trailing bytes: concatenated fragments/extra `}` sanitize from the first object) + `null `-args empty map, both also fixing the non-stream lane. CallerTools bridging preserved (Zen-scoped, no Go counterpart): dropped calls flush after visible tools as start + sanitized delta + stop under the bridged name (non-stream lane has no bridge; stream sanitize-after-bridge is the consistent application), untranslatable fallback `{}` unchanged, dropped check accepts raw or uncloaked declared name. Divergences classified: Go seeded state emits empty message id (`SeedStreamState` leaves `MessageId:""`) — Rust keeps chunk-derived id, deliberate improvement, projection placeholders seeded ids; Go double-flush leak — `flushDSML` leaves `DSMLBuffer` set, so `EnsureStreamClosed` after a finish-flush re-emits the raw DSML as a text block when the terminal was not already sent — Rust clears the buffer, recording feeds production order (`[DONE]` then Ensure) where the leak is unreachable, bug not copied; reasoning-only text fold dropped (bansos leftover, Go emits thinking block only — behavior change, generator caught it); held-probe text block left open at finish-order flush is Go's own sequence, kept exact. Three-way: decolua @`44e0aa4ffabc` `open-sse/translator/response/openai-to-claude.js:218` buffers args and `:232` emits one sanitized delta before stop (Read-only sanitize `:15`, delta only when buffered non-empty, no DSML in the stream encoder) — Go's wider sanitize set, always-delta (`{}` empty) and DSML lane win. TR7 verdict (ledger only, no code): Zen responses-wire still unreachable (no live free model declares it); bansos encode/decode stays Zen-scoped, Go `buildResponsesBody` passthrough deferred until a free model declares Responses; TR2 native-passthrough branch point kept. Remaining named: paid pricing tables + non-zero cost stamp (shared with TR4/TR5), split-JSON SSE rejoin (`pendingJSON`, Go `response_stream.go:76` — handler frame splitter drops unparseable frames today), device probe owed (below). Provider wire untouched, bind gate/auth off intact. |
| TR remainder closure (split-JSON + bounds) | Go `response_stream.go:68-92`/`usage.go:65-94` @`82f140b` + decolua @`44e0aa4` | **done (bounded)** | Counts up front: cargo **166 -> 168 tests** (8+25+84+51); split-JSON fixture splits a chunk payload at **every byte** (held -> complete, rejoined identical) + three-way/malformed/mismatch/never-completed/cap cases; **no Go recording this slice** (no Go toolchain in sandbox; behavior source-traced from Go @`82f140b`, no exact-diff claim — overlap n/a, generator n/a, stated not hidden). Landed: `PendingJsonRejoiner` (Go `pendingJSON`): truncated-prefix payload held (1 MiB cap, Go `maxPendingJSON`) and prepended to next frame, wired into Anthropic stream, Responses stream, and non-stream fold lanes (previously unparseable frames dropped, losing split chunks); malformed/over-cap/never-completed are named `Dropped`/`finish` reasons, fragment dropped, lane continues (Go returns unmarshal error — client-visible difference: Go caller fails the stream, Rust skips the bad frame and keeps serving; deliberate fail-soft divergence). Truncated-vs-malformed is a structural prefix scan (bracket stack/string/escape/partial literal) vs Go error-string match. Buffered-sanitize bounds (Pax should-fix): tool args capped 1 MiB/tool + 4 MiB total across parallel tools, DSML buffer 1 MiB; overflow aborts mid-tool (further fragments dropped) and `finish` emits a named error frame — never truncated args a client would execute (Go has no such caps: unbounded `ToolArgBuffers`/`DSMLBuffer`; client-visible difference only past caps, where Go would emit the huge sanitized delta and Rust errors). DSML double-flush divergence classified: **Go bug, not copied** — `flushDSML` leaves `DSMLBuffer` set so `EnsureStreamClosed` after a finish-flush can re-emit raw DSML as text; Rust clears it; client-visible difference is Go-only raw-marker leak in that ordering, unreachable in production `[DONE]`-then-Ensure order. Kilocode pin provenance reconciled: pin `c1579ec` **is present** in `~/workspace/.tmp/kilocode-research` (prior unit checked a different clone); cited lines verified at pin: `constants.ts:19` ai-gateway base, `:37` base resolver, `:65-66` OpenRouter base, `:89-90` anonymous key, `models.ts:39` `isFree`, `models.ts:248` conditional Authorization — provider-unit citations stand pin-exact. TR7 verdict restated: Zen responses-wire unreachable (no live free model declares it), bansos encode/decode stays Zen-scoped, Go `buildResponsesBody` passthrough deferred until a free model declares Responses, no code. Paid pricing sized, **named remainder**: Go `internal/pricing/tables.go` 520 + `cost.go` 409 + `user_pricing.go` 88 lines, JS `pricing.js` 541 — porting tables + non-zero stamp + user-pricing override is its own unit (rate freshness/sync semantics need their own recording); no rate invented, free/unpriced omission stands exact. Three-way: decolua stream encoder has no split-JSON rejoin (JS `openai-to-claude.js` parses whole events) — Go lane wins. Provider wire/rotation/JA4/bind/auth untouched. Device owed: full-stream-to-file batch (parity tool/terminal/blank-name, Anthropic media/inline/sanitize, TR6 stream lane) on port 20128. |
| Paid pricing unit | Go `internal/pricing/{tables,cost,user_pricing,format}.go` @`82f140b` + decolua `open-sse/providers/pricing.js` @`44e0aa4` | **done (bounded)** | Counts up front: recorded **948/948 exact** (936 `PricingRecord` projection cases: every table row — 162 canonical x2 shapes + 239 provider + 54 patterns x2 — plus 46 hand + 220 generator seed 20261224, deduped; generator `gen_pricing.py` sha256 `f538ac02…`, evidence `~/workspace/scratch-9router-pricing`, local only; +12 direct `IsFreeModel`/`FormatPerTokenPrice`/`EstimateCost`/`EstimateCostBreakdown` cases) from real Go pricing package in a throwaway copy with projection wrapper (synced-catalog lookup never installed either side), gate behavior pass 948/948 (fmt/size package-wide checks fail on scratch crate/path deps, out of slice scope; repo fmt/clippy clean), fuzz seed 20261225 **240/240** fresh beyond the recorded corpus, cargo **168 -> 178 tests** (16+25+85+52). Overlap accounting: disjoint from prior translator corpora by construction (pricing projection wrapper, different inputs/seed, not re-runs). Landed: `router-core::pricing` — generated tables (162 canonical + 239 provider + 54 ordered patterns, programmatic from Go `tables.go`, itself generated from decolua pricing.js upstream v0.5.91 + Go provider additions; static snapshot, both MIT), resolver order overlay > provider table > free namespace/`big-pickle` > canonical tail/full > patterns, `[1m]`/codex `-review` suffix retry with exceptions, pattern `*` crosses `/` case-insensitive first-match, cost formula term order bit-identical (cache-inclusive prompt, subset clamps, zero-rate fallbacks, 1-hour write at creation rate x8/5, long-context strict-threshold partial merge), user overlay from `userModelPricing` settings parsed at boot and replaced on every persisted write (live without restart; malformed rows dropped with named warning, valid rows kept), Anthropic non-stream + stream terminal `cost`/`cost_details` stamp (zero/unpriced omitted exactly, zero side omitted, stream prices reported usage before prompt-estimate fallback, no usage no stamp, flat cached wins over nested), activity events persist cost + cache-creation/1h/reasoning tokens (old JSONL/rollups readable via serde defaults; rollups/stats aggregate cost), dashboard usage/chart/nodes/daily/details read persisted cost instead of hardcoded 0 (api-keys stays 0: no keys exist), `/v1/models` + `/api/models` publish Go `OpenRouter` pricing shape (free ids zero object, unpriced omitted, combo inherits first flattened leaf even when unknown). One calculation feeds wire stamp and ledger. Divergences classified: models.dev synced-catalog layer **named remainder** (Go resolves it between provider table and free/canonical; no synced rate store here yet, static tables are dated, no rate invented — freshness/sync is its own unit); lane spellings `zen`/`oc` and `kilo`/`kc` canonicalize to `opencode`/`kilocode` in overlay keys and seeds (this router publishes bare ids, one operator row prices every surface; Go exact-provider lookup excluded from corpus); negative/non-finite overlay rates drop the row with a warning (Go accepts negative rates; a price is not a credit); Go stream/non-stream 1-hour capture gaps preserved (stream state and Go's fresh non-stream usage miss the 1-hour split — Rust stream matches, Rust non-stream reads the flat field Go drops, deliberate improvement); overlay pricing a free/`-free` id stamps cost but models list still publishes zero (Go `BuildOpenRouterPricing` free check before overlay, preserved exact, binary-probed); JS 1-hour formula (`cache_creation_1h` or input x2) and JS long-context spread lose to Go. Pax round-1 blocker resolved by including activity/dashboard/models in-unit rather than stamping wire alone; Pax round-2 no blocker pre-push, should-fixes folded: persisted cost freezes the rate at record time (overlay corrections do not restate history, pre-pricing events read cost 0 — dashboard totals are priced-history totals, not complete lifetime spend), api-keys cost 0 is a no-keys claim expiring when keys/auth land, combo first-leaf/unknown-leaf-omit stated above, generated-table regeneration path in the table header. Provider wire/rotation/JA4/bind/auth untouched. Device owed: attested-artifact batch on port 20128 (health, models pricing, Anthropic priced/free stamp, dashboard cost). |
| Fusion/smart execution | Go `combo_fusion*.go`/`smart_router*.go` @`82f140b` + decolua `open-sse/services/combo.js`/`systemoneRouter.js` @`44e0aa4` | **done (bounded, device owed)** | Counts up front: cargo **178 -> 187 tests**; recorded **738/738 exact** (ComboRecord 641 + InjectPrefixSystemPrompt 97; 230 hand/seeded inputs seed `20261226` + rust-anything generated, 121 generated dropped as uncallable), fuzz **411/411** seed `20261227`, gate behavior/recording/coverage/fmt/clippy/tests pass, only size heuristic fails (10641-line port incl. `router-translator` path dep vs 239-line recording wrapper; wrapper unit undercounts the Go cores it extracts). Corpus disjoint from translator/pricing corpora (own wrapper/inputs/projection, zero overlap). Identity-lock prerequisite landed first and gated alone (178 green): snapshot identity/headers under store lock, execute outside, CAS/generation rotation write-back, concurrent fixture proves parallel legs + exactly one mint + burned session preserved. Fusion: availability-filter (disabled buckets, all-disabled 503, empty 400), panel cap **5 + judge** (Jayden 2026-12-23; Go/JS fan out to all members — beyond-cap skipped with named log, quota-amplification log per fan-out), judge custom `judgeModel` even beyond cap else panel[0], unresolved judge 502 **before** panel burn (Go resolves after panel and clears unavailable custom judge to panel[0] — classified divergence), 1 member plain fallback, 0 answers 503, 1 answer re-dispatch original body (Go; JS returns directly), panel body `stream:false` tools stripped + tool history flattened (Go shape wins over JS), JS `stream_options` strip + `input[]` flatten adopted, parallel quorum 2 clamped to panel size (JS; Go unclamped), grace 8s after 2nd success, hard 90s, stragglers aborted (Go cancel; JS ignores), answers non-empty panel order, anonymized `[Source N]` judge prompt appended as user turn with original stream/tools restored (judge-injection parity fixture: forged source/end markers + ignore-instructions answer recorded), panel buffered only, judge may stream, Anthropic + Responses threaded via chat lowering (probe-verified), per-leg activity rows + judge row incl. failed legs (requested=combo groups the fan-out, model=leg, cost sums legs, client usage judge-only; no separate grouping id — requested+timestamp is the join). Smart: default router `oc/jev-1.13-free` — unresolved at probe time; **F1 (2026-12-27) admits jev as non-chat `systemone` seed+sync row (type `decision` exception), excluded from chat lists/`/v1/models`/fusion panel, meta kind `systemone`, so default resolves; device-pending**; **F2 (2026-12-27) eval proof: stub-upstream tests (internal evaluator seam, production Zen target/8s unchanged) prove choice+confidence reorder, session pin, switch only >=0.8, fail-open 500/timeout, state never logged; judgeModel naming a systemone kind is a named 400 before panel dispatch**; **F3 (2026-12-27) doctor reports default smart-router resolution against the availability catalog (resolved systemone vs unresolved fail-open, device-pending) and the dashboard router chip labels the default as a default only, never claiming active routing**; 8s eval, state latest user turn capped 2000 (char-boundary cap; Go byte cap can split UTF-8 — classified), criteria canonical model keys (Go stored strings — classified), POST `/systemone` via Zen fingerprint client + identity, choice-first probability-desc stable order, outside choice unchanged, strict pin no eval, smart-switch threshold 0.8 (-70/-90/custom ladder recorded), per-turn no pin, all failures fail open, pin `combo:session` TTL 2h cap 5000 prune expired then oldest quarter, cleared on pinned transient failure, invalid if model leaves combo, session-id header priority + body metadata recorded. Cheap wins recorded individually: `customPrompt` prefix system injection (Claude/Responses/chat slots; applied to panel+judge, Go fallback handlers only — classified; its tokens are inside each leg/judge usage, so customPrompt cost is counted per leg, not once), `fallbackStatusCodes` per-combo trigger set fail-open global (5xx always advances; narrowing can drop 429, widening can add 400), sticky precedence before capability/cooldown float (full Go conversation-keyed sticky not ported — named boundary). Fixture-only (not recorded): panel cap, quorum clamp, SSE/Responses panel-text extraction wider than Go chat-JSON, driver degradation/activity rows. Sandbox probe 2026-12-23: doctor ok (bind gate, JA4 `t13d1713h1`), serve+`/health` ok, fusion combo chat/Anthropic/Responses 200 via 1-answer re-dispatch (Zen leg sandbox 429, Kilo leg ok, leg activity rows error+ok+main), smart combo fail-open warn + stored-order failover 200. Pax round-2 no blocker pre-push (identity CAS closes race; should-fixes folded above). Device batch owed (attested CI artifact, judge synthesis+stream, cap-skip log, smart pin-or-fail-open, Anthropic/Responses fusion, fusion 2+ free members judge answer + leg rows, smart pin/switch or fail-open, customPrompt/fallback/sticky). |
| A1 rusqlite dual-write stage | Go `internal/db/{usage,usage_retention,schema_tables,client}.go` @`82f140b` + decolua `src/lib/db/{schema,repos/usageRepo}.js` @`44e0aa4` | **done (staged, device PASS 2026-12-23)** | Counts up front: recorded **40/40 exact** real Go `A1Record` projection (seed + real `InsertRequestDetail`/`UpsertUsageDaily`/`PruneRequestDetails`/`GetDatabaseStats`/`VacuumDatabase` over temp SQLite, Go DDL via `coreSchema`/`ensureTable`; 2 hand + 38 generator seed 20261223), fuzz seed 20261224 **24/24** — 40/40 coverage scope stated (Pax nit): the projection covers Go detail/daily/prune/stats/vacuum behavior over temp SQLite only; it does not cover the dual-write record path under lock, JSONL backfill/reconcile, payload shapes, `dateKey` timezone bucketing, doctor output, or Android runtime — those are cargo fixtures (incl. Pax locked-DB + tz fixtures) and the owed device probe. Gate behavior pass (fails only on 22 unrelated bridged `internal/db` exports with no cases — unit-file-in-package remainder), cargo **187 -> 192 tests** (190 at first A1 commit, +2 Pax round-1 fixtures), fmt/clippy `-D warnings` clean. rusqlite **0.44.0** bundled SQLite **3.55.0** (resolved latest crates.io 2026-12-23; CVE responsibility: bundled version is ours to bump — cadence stated (Pax nit): Dependabot + `cargo update` checked before every release, a bundled-SQLite security advisory triggers an out-of-band rusqlite bump rather than waiting for the next release, doctor prints the exact version so a stale bundle is visible). Store `<data_dir>/activity/activity.sqlite3` (0600, dir 0700, WAL/`synchronous` NORMAL/cache -8000/FK ON, single connection under store mutex; `busy_timeout` 5000 only for open/DDL/backfill (store unshared), dropped to **100ms** for the record path (Pax should-fix: 5s under the store mutex would stall every store-touching request behind a locked DB — now the insert fails after ≤100ms, counted+logged, JSONL record stands; locked-DB fixture proves record latency bounded + failure counted + JSONL intact)), Go-named tables `usageHistory`/`usageDaily`/`requestDetails` with DDL-compatible columns incl. Go-only `clientKey`/`sessionTag`/`tags` — **compat claim precise**: DDL-compatible only, not a full Go database (no settings/connections tables), `tokens`/`meta`/daily payloads are 9router-rs shapes carrying a `_v: 1` shape-version marker (Pax should-fix; rows written before the marker read as v0, so a future shape change is detectable), credential columns stay empty, no verbatim content/keys stored or logged. Backfill idempotent one-tx `INSERT OR IGNORE` (crash = rollback, resume same state), JSONL untouched until reconcile counts/token-sums match, numbered 0600 JSONL backups before first creation (retention 3 newest/file, older pruned at backup time), corrupt lines quarantined-counted distinctly (full-scan count, lines stay on disk), append/insert failures logged+counted (loss accepted, chat never blocks). Dual-write on record/import/prune/clear; reads stay JSONL this stage. **Cutover exit**: one device-verified release with doctor `reconciled`, then read-switch unit, then JSONL writer removal after one more device PASS. **Rollback**: delete/rename DB or `ROUTER_ACTIVITY_DB=off` — JSONL authoritative throughout; absent/corrupt DB is an explicit doctor/log error, never silent empty. Vacuum real (`VACUUM` + freelist reclaimable in stats), import reports activity sections ignored (Go backup excludes usage). Divergences classified (Pax should-fix): daily `dateKey` local (JS parity, deliberate) vs Go UTC — near-midnight events bucket on the local day (fixture: 2026-12-22T17:30Z at +07:00 lands `dateKey` 2026-12-23, Go UTC would say 2026-12-22); consequence is dashboard day boundaries follow the operator's day, and the read-switch must not silently rebucket existing daily rows. History timestamps RFC3339 millis (JS/detail shape, deliberate) vs Go second-precision history stamps — same fixture pins `2026-12-22T17:30:00.123Z`; fractional seconds parse in Go/JS RFC3339 readers and string ordering stays chronological within our rows, so prune cutoffs compare correctly; detail id = event id vs Go millis-model; no Go async writer queue (sync insert under mutex, measured record 2000: dual 1.96s vs JSONL-only 0.20s on sandbox fs — ~1ms/completed request, negligible vs upstream latency, stated not hidden); no activity retention loop yet (prune endpoints only) — remainder expiry/trigger named (Pax should-fix): the Go `usage_retention` loop lands in or before the read-switch unit, triggered by the doctor-`reconciled` device-verified release that gates read-switch, and ships standalone before JSONL-writer removal if read-switch slips — not open-ended past that gate; prune rewrite still drops corrupt JSONL lines from disk (pre-existing, counted before). Binary 11,505,648 -> 13,594,960 bytes (**+2,089,312, +18.2%**, host release; spike predicted +1.84MiB) — size growth accepted for the A1 stage (Pax nit, stated not hidden; revisit only if a later unit adds another bundled engine). Android: build-time PATH shim only (exec wrapper to API21 clang, symlink breaks, no `CC_*` env — btls-sys), runtime shim none (statically bundled); **push sequencing (Pax blocker)**: workflow shim committed by Jayden as `aa85a92` on `d1464e2` before the A1 push (A1 rebased on top, fast-forward, no workflow files in the A1 diff); CI (android-artifact) green before the device batch ran. **Device PASS 2026-12-23** at `7dfa605`: CI run 51274703180 headSha-filtered success, artifact sha256:26fc4cb8, attestation verified; doctor pre-start reported DB absent with JSONL authoritative; start health ok; stats requestDetails/usageHistory 42; vacuum success; chat oc/big-pickle 200; restart persistence stats 43/43 (+1 chat); doctor `sqlite 3.55.0 rows 43 jsonl 43 corrupt 0 backups 1 reconciled`; activity dir 0700, DB/WAL/SHM/JSONL/backup 0600. Honest limits: BEFORE old binary was not running (stale pid, stats/usage empty), so before API totals were NOT captured; usage totalRequests 31 is a usage-window count and differs from the 43 history rows — totals are not claimed identical across surfaces. Read-switch still gated on one device-verified release per cutover exit above. Provider wire/fingerprint/429 rotation untouched. |
| A1 read-switch | Go `internal/db/{usage,usage_retention,usage_retention_loop}.go` @`82f140b` + decolua @`44e0aa4` (no JS read-switch counterpart; storage switch declared Rust-native with parity projection) | **done (device PASS 2026-12-24)** | Jayden verbatim "A1 read-switch next" on main `5627745`. SQLite `usageHistory` is now the primary read source for every usage/history/byApiKey surface (events reconstructed field-for-field from columns + `tokens`/`meta`; detail rows are diagnostics only); JSONL stays dual-written as fallback/rollback: `ROUTER_ACTIVITY_DB=off`, corrupt DB (`PRAGMA quick_check` on open, before any write), open/backfill failure, or a failed DB read (counted `read_fallbacks`, logged) all serve JSONL, never a silent empty/partial history. A dual-write failure since open marks the DB lagging and reads union SQLite+JSONL deduped by id until the next open backfills/reconciles. Backfill stays idempotent one-tx `INSERT OR IGNORE` (missing rows restored, dedupe by id, JSONL untouched); rollups rebuild from the primary store on open (local day keys preserved, no rebucket). Retention: Go bounds landed — `requestDetails` pruned past 30d / newest 5000 in 5000-row chunks, pass on open + at most every 6h on the record path (divergence: no timer thread vs Go 60s/6h loop), fail-open counted+logged, history reads unaffected; `usageHistory`+JSONL ledger kept until operator prune endpoints, which bound both stores together (Go ledger opt-in parity); JSONL backups 3 newest/file. Doctor truthful: source (`sqlite-primary (JSONL fallback/rollback)` / disabled / absent / ERROR fallback), rows vs JSONL, corrupt, backups, reconciled or backfill-on-next-serve, retention bounds. Counts: parity projection 240/240 generated events (seed 20261224) SQLite read == JSONL read field-for-field incl. apiKey snapshots/Option fields, + fixtures parity-primary-after-JSONL-removal, missing-row backfill, corrupt-DB fallback, detail-retention-without-history-loss, locked-DB lagging union; cargo 266 -> 270, fmt/clippy clean, fresh+seeded+corrupt+rollback isolated serve smoke (API+doctor) in push report. JSONL writer removal remains the named follow-up after one device PASS on reads. Blocker fix (Snap gate): prune/clear rewrote JSONL before the SQLite delete, so a locked DB reported success, JSONL was gone, and rows resurrected from the unpruned DB with doctor falsely promising backfill. Now every destructive path deletes SQLite FIRST in one transaction (history+details+daily; prune stages kept month files to temp, daily rebuilt from kept set in-tx, staged files renamed only after commit) and aborts before JSONL/memory on failure with `success: false` + error from prune/prune-usage/vacuum; import-replace propagates clear failure, import appends JSONL before memory/DB apply (mirror failure = lagging/backfill), legacy migrate renames only on import success; detail-retention stays chunked fail-open (diagnostics only), backfill one-tx, rollups temp+rename. Doctor reconciliation is directional: JSONL-ahead = backfill on next serve, DB-ahead = backfill will not remove DB rows (operator prune/clear), equal-count sum mismatch named. Locked-DB fixtures prune+clear+import-replace (JSONL intact, counts unchanged, succeed after unlock) + doctor DB-ahead; cargo 270 -> 272, fmt/clippy clean, fresh seeded locked prune/clear serve+doctor smoke in push report. Device PASS 2026-12-24 at main `f070abe` (attested artifact, isolated seeded data): seeded total 2; locked prune `success: false` pruned 0, JSONL sha intact, total 2; chat 200 total 3; prune `success: true` pruned 2, total 1 (no resurrection), doctor sqlite-primary rows 1 jsonl 1 reconciled retention details 30d/newest 5000; JSONL removed -> doctor DB-ahead wording exact (backfill will not remove DB rows), total still 1 SQLite-primary; `ROUTER_ACTIVITY_DB=off` rollback total 0 + disabled doctor line; corrupt DB doctor ERROR JSONL fallback; real install restored health 200, doctor rows 45 jsonl 45 reconciled. JSONL writer removal remains a later-release follow-up (dual-write retained this unit). |
| J1 JSONL writer removal | A1 rows above (cutover exit met: reconciled + device PASS 2026-12-24 at `f070abe`, governance device PASS 2026-12-27 at `b66a97c`) | **done locally, device-pending (2026-12-27, Harry direction)** | SQLite is the only activity store: record/import/prune/clear are DB-transaction-only (import one tx incl. daily buckets; locked-DB/DB-error aborts before memory change), `append_event`/lagging union/read fallback deleted, recent ring + `next_id` seed from DB (`MAX(id)`), DB insert failure counted+logged (event in ring/rollups only, loss accepted per ledger). One-time migration: unmigrated `events-*.jsonl` present on open (fresh DB or existing dual-write DB) backfills idempotently one-tx, reconciles every scanned id present, renames month files `.jsonl.migrated` (never deletes/overwrites, corrupt lines counted + preserved in renamed file, numbered backups before fresh DB creation retained); after rename no JSONL exists or is written, so migration cannot rerun and prune/clear cannot resurrect. Legacy `activity.json` imports DB-direct, renamed only on success. `ROUTER_ACTIVITY_DB=off` is a logged no-op (no JSONL rollback); corrupt/unopenable DB = explicit error state, doctor ERROR `no fallback store`, reads serve recent ring only, JSONL left unmigrated for manual recovery. Doctor claims kept true in J1 (sqlite-only/absent-migrates-once/ERROR wording, RTK suffix from DB); full doctor/env wording pass is J2. Fixtures: migration once+renamed+corrupt preserved, parity 240 generated, fresh no JSONL + id continuity + prune/clear restart no resurrect, migrated prune/clear restart, legacy import, corrupt-DB error, locked-DB record/prune/clear/import. Counts: cargo **531 -> 534** (activity 23), clippy `--workspace --all-targets -D warnings` clean, fmt clean, rustdoc `-D warnings` clean, suppressions 0, isolated serve smoke PASS=17 FAIL=0 (fresh health/login/key/chat-502-upstream-offline/usage, no JSONL, doctor sqlite-only rows 1, secret absent; seeded JSONL+corrupt migrated+renamed, usage 3, prune, restart usage 0/doctor rows 0 no resurrect). No web touched. |
| Keys/auth 1b vault | Go `internal/vault/vault.go` + `internal/handlers/dashboard/vault.go`/`settings.go` (`secretSettingKeys`) @`82f140b`; decolua @`44e0aa4` has no vault counterpart (checked 2026-12-24, landing copy only) | **done (bounded, device PASS 2026-12-24)** | Jayden verbatim "Accept recommended 1b scope"; env-only master (Snap: not keyfile). 1b-0: settings/export/import share one secret denylist (password/oidc/webhook/ssoLastTestOk/mitmSudoEncrypted/kiloApiKey+sealed pair/localUpstreams/tunnel/tailscale/tokenVersion + audited token/credential-section plants — ciphertext strips too; nested secret-shaped fields sanitize recursively, pre-existing blocked override headers strip on read/export/persist); `connectionState`/`customModels` recursively sanitized on import and export (secret-shaped fields dropped); provider override headers additionally block x-api-key/api-key/x-goog-api-key/proxy-authorization/x-auth-token/x-access-token/set-cookie (Go list + hardening); unused webhook/tunnel/tailscale secret writes refuse named 501 (blank no-op), pre-existing values drop on next persist. 1b-i: `kiloApiKey` + `localUpstreams[].apiKey` seal under Go envelope exactly (per-secret random DEK, AES-256-GCM, base64 std `nonce||sealed`, no AAD; sibling `*WrappedDek`/`*Ciphertext` keys mirror Go columns, plaintext removed) via `aes-gcm` 0.11.1 (latest crates.io 2026-12-24). Opt-in `ROUTER_MASTER_KEY`/`_PREVIOUS` base64 32-byte; absent = plaintext + doctor warn; malformed = refuse seal + doctor ERROR (hardening over Go warn-and-plaintext, declared); sealed wrong/absent at boot = named error, typed key empty, sealed bytes never overwritten; blank/byte-identical writes preserve stored slot, and an unopenable sealed slot (current+previous) refuses ANY change by name — new plaintext under a wrong master, planted/changed sealed pair (absent slot included), upstream deletion — both slots fixture-proven pair byte-identical, correct-master identical plaintext preserves pair, new plaintext reseals; both-shape (plaintext+sealed) slots count both ways and migrate the plaintext; previous-only doctor wording names open-only/sealing-refused; boot migration persists tmp+rename 0600; plaintext migrates+persist on boot when enabled (after bansos legacy import, so imported plaintext seals first boot; bansos backup leg: numbered backups are NOT rewritten and may hold pre-import plaintext, retention 3 + 0600, doctor legacy line counts them — delete backups to close). `GET /api/vault/status` {enabled,sealedCount,plaintextCount} + `POST /api/vault/rotate` {masterKey}->{status,rewrapped,failures[]} Go/UI shapes, dashboard-gated, failures named byte-identical, new key never logged/persisted; doctor vault counts/state line. Counts: rust-anything 6.3.0 analyze readiness 59, bridge keeps pointer constructors/methods in Go (only `DecodeMasterKey` bridgeable; Seal/Open random+pointer refused — projection declared, bridged gate N/A); Go recorded leg (throwaway copy of real `vault.go` @`82f140b`, log import stubbed only): **380/380 exact** projection replay (385 generated = 65 hand + 320 fuzz seed 20261225, 5 duplicates deduped to 380 unique; seal shape/open/tamper/wrong-key/previous/rewrap/rotate/decode/env/disabled, error strings byte-exact incl. Go base64 `illegal base64 data at input byte N` + newline-skipping, fixed in `b64_decode` after baseline 313/380), fuzz seed 20261226 **380/380 exact** fresh, cross-open Go-sealed/Go-rewrapped in Rust inside the corpus (107 cases seed 20261225) and Rust-sealed/Rust-rewrapped opened by real Go **120/120 exact** (60+60); + independent Node-crypto envelope vectors seed 20261224 **240/240 exact** (open/tamper/wrong-key) + fixed cross-vector fixture; cargo 272 -> 282 (gate-fix fixtures +2), fmt/clippy clean; fresh isolated serve+doctor smoke 15/15 (fresh/migrate/sealed-restart/rotate+restart/wrong/absent/malformed/export+settings secret-absent) in push report. Divergences: counts are credential slots (Go counts connection rows incl. empty as plaintext); storage is config sibling keys (Go DB columns); malformed-master hardening above; env previous-only: Go `NewFromEnv` ignores `_PREVIOUS` without current (disabled), Rust opens with previous alone (recorded divergence, 1 case); bad key lengths are type-level in Rust (`[u8;32]`) vs Go runtime errors; non-UTF8 plaintext Go carries as bytes, Rust `&str` refuses (5 classified divergence cases total in the recorded corpus). Secrets never logged, synthetic only. Device PASS 2026-12-24 at `b5850eb`: doctor migration sealed 2 / plaintext 0, config mode 600, no plaintext slot; mitm/secrets absent from settings + export (pre-existing `x-api-key` override stripped, `X-Custom` kept), status enabled sealed 2 / plaintext 0; import-planted `mitmSudoEncrypted` absent with sealed pair preserved; wrong-master PUT refused with config byte-identical; absent-master planted sealed pair refused and not persisted; correct-master PUT sealed; rotate rewrapped 1 failures []; previous-only doctor wording exact (`PREVIOUS only`, sealing refused, sealed 1 / plaintext 0 after rotation leg); real install restored health 200, doctor `vault: disabled (no ROUTER_MASTER_KEY); no credential slots` — opt-in master not set on the real install, no slots to seal there. |
| Synced-catalog pricing (models.dev) | Go `internal/providers/catalog_sync.go` + `aliases.go` + `internal/pricing/cost.go` @`82f140b` + decolua pricing/sync @`44e0aa4` | **done (bounded)** | Counts up front: recorded **269/269 exact** (29 hand + 240 generator seed 20261226, deduped; generator `gen_synced.py` sha256 `de7a220b…`, evidence `~/workspace/scratch-9router-synced`, local only) from real Go pricing + catalog code in a throwaway copy (verbatim `cost/tables/user_pricing/format/catalog_sync/aliases.go`; stubs only for log/atomicfile/registry surface pricing keying does not read; const catalog URL edited to a var so the parse tier runs the real `SyncModelCatalog` against an httptest server — stated edit), three ops in one projection wrapper: resolver with the synced map installed via `CatalogPricingLookup` (provider-beats-synced, overlay-beats-synced, synced beats canonical/patterns, explicit zero, miss fallthrough, `[1m]`/codex `-review` suffix retry rerunning the chain, tier threshold, alias/candidate/bare keying), parse tier (valid/zero/missing-input-or-output dropped, alias key expansion 19 `ProviderAliases` + 149 `ProviderAliasMap` entries ported full, slash-colon base = strip after FIRST `/` then before first `:` — Go code over its own comment, JS last-segment divergence stated, first context tier size>0 both rates, modalities/limits ignored), cache tier (`LoadCatalogFromFile` ISO + epoch-ms `syncedAt`, bare key, tier, whole-file malformed). Gate behavior pass 269/269 (gate fails only scratch artifacts: generated-lib clippy, size heuristic over path deps, projection-literal heuristic, 10 unrecorded sibling exports in the bridged files — same class as prior units; repo fmt/clippy `-D warnings` clean), fuzz seed 20261227 **240/240** fresh (disjoint from paid-pricing 20261224/25), cargo **192 -> 205 tests** (25+25+103+52; +3 Pax round-1 fixtures: foreign-section preservation, lane-keying gap, ETag-restart-304/preservation-across-rewrites). Landed: `router-core::pricing::SyncedPricing` (prices + synced_at + malformed count) + `CatalogCache` Go-shape `{syncedAt, models:{}, providers:{}, prices:{…}}` parse/serialize, resolver order overlay > provider table > **free > synced** > canonical > patterns, `PricingSeed` carries an `Arc` synced snapshot (one calculation still feeds wire stamp + ledger + models list), server background sync off the request path (cache load at boot from `<data_dir>/model-catalog.json`, first sync 30s after serve then 24h, ETag/`If-None-Match` 304-keep, non-200/malformed/over-cap retain old + last error, 50MiB cap, 60s timeout, plain wreq client as the Kilo catalog — never the Zen fingerprint client), atomic 0600 cache write, `doctor` line `pricing catalog: models.dev cache … synced … (age …, fresh/stale) rows N malformed M last error: …` with absent/malformed/off explicit and the keying note on every line (`synced keying: Zen lane via opencode rows only; kc/kilocode never reaches models.dev kilo rows (Go gap preserved), Kilo lane priced by static tables/overlay`). Local probe PASS (seeded cache: doctor fresh/source/rows, `/api/models` combo first-leaf synced rate 1.5/2.5 for a synced-only model, overlay 3/4 wins on restart, `big-pickle` zero despite paid synced row, stale 25h cache labelled stale and still prices, malformed cache doctor + static fallback with health 200, restart persistence). Host release 13,596,624 -> 13,709,904 bytes (+113,280, +0.83%); Android aarch64 cross-build (NDK r27c recipe, shim, no CC env) passes at 12,854,456 bytes. Divergences classified: **free-before-synced** (deliberate divergence, Pax-accepted and **accepted by Jayden 2026-12-23** — decision record: resolver order overlay > provider > free > synced > canonical > patterns stands as shipped: Go resolves synced before free, JS checks synced only when not free — cline-free only there; Rust extends to `big-pickle`-class, excluded from the Go corpus, cargo fixtures prove `big-pickle` + `cline-free/<paid>` zero against paid synced rows); **negative/non-finite/malformed rows drop+count** per-row lenient (Go passes negatives through and fails the whole sync on a type error; whole-body bad JSON still errors retaining old; excluded/expected-diff, cargo fixtures prove); cache mode **0600** vs Go 0644; **ETag persisted/restored** JS-like (Go loses it on restart) plus `lastError`/`malformed` cache extras foreign loaders ignore; **doctor source labelling** addition (Go/JS label no price source; prices stay unlabelled); **`ROUTER_CATALOG_SYNC=off`** kill-switch JS parity (seeded cache still loads/prices, refresh stops); deterministic document-order dedupe/key-collision and sorted reverse-alias expansion (Go map iteration nondeterministic); **pricing-only scope**: modalities/limits NOT ported, but a foreign cache's `models`/`providers` sections are preserved verbatim as raw JSON across every rewrite (sync success, failure `lastError` persist, 304) — fixture-proven no-clobber, only a cache that never had them writes empty objects; body cap refuses on declared length + post-read check (wreq `stream` feature stays off so the fingerprint client surface is unchanged; a lying chunked body is still rejected, just after allocation). Known Go keying gap preserved exact, consequence stated plainly (doctor + module docs, fixture-proven): seeds/dashboard canonicalize `zen`/`oc`->`opencode`, so synced prices the Zen lane via models.dev `opencode` rows (direct `zen` spelling misses, as Go); `kilo`/`kc`->`kilocode` never reaches a models.dev `kilo` row (only `kilo-gateway`/`kgw` map there), so **synced never prices the Kilo lane** — static tables/overlay do; no claim of both-lane synced coverage. Parse memory bounded (Pax round-1): borrowed `RawValue` slices, no whole-body DOM, body buffer moved into the parse task without copy; measured 2026-12-23 against the live models.dev body (7,428,740 bytes, 330 providers, 12,984 rows, malformed 0): DOM parse peaked 95.1MiB RSS (~13x body), raw-slice parse 13.5MiB; on a 48,174,702-byte scaled body under the 50MiB cap: 558.6MiB -> 68.3MiB (~1.4x body), rows identical both scales. 50MiB cap kept at Go parity because peak is now bounded near body+map. ETag restart fixture: persisted ETag restored from cache file alone, sent as `If-None-Match`, 304 keeps rows. Device PASS 2026-12-23 at `79927f9`: CI run 51286555769 headSha exact, artifact sha256:b74ea7b4 attestation verified; seeded cache doctor fresh rows 2 sync-off; `combo/syncedprobe` pricing input 1.5/output 2.5/cached 0.15; `combo/freeprobe` 0 (free-before-synced); malformed cache doctor MALFORMED + static fallback; absent cache static only; live first-sync rows 12984 malformed 0 fresh, cache 0600 1,663,149B; stale cache age 3d 8h labelled stale + kill-switch off; real server restored on default data, health ok. Batch caveats (not code): `~/9router-rs-device` did not exist (batch ran from the binary's directory), first stale `sed` missed on the space after the colon, pricing grep truncated before pricing fields then a python leg proved values, stop pid/data-dir ordering miss. |
| Synced-catalog modalities/limits (models.dev) | Go `internal/providers/catalog_sync.go` (`SyncModelCatalog`/`GetCatalogModalities`/`GetCatalogLimits`/`LoadCatalogFromFile`) + `capabilities.go`/`caps_detail.go` overlay @`82f140b` + decolua `src/lib/modelCatalog/sync.js` + `open-sse/providers/catalogOverride.js` @`44e0aa4` | **done (bounded)** | Counts up front: recorded **255/255 exact** (15 hand + 240 generator seed 20261228, deduped; generator `gen_cases.py` sha256 `5e4e1542…`, evidence `~/workspace/goals/9router-rs-next-unit-with-jayden/scratch-modalities`, local only) from real Go catalog code in a throwaway copy (verbatim `catalog_sync.go` except const catalog URL -> var so `SyncModelCatalog` runs against httptest — stated edit; `aliases.go` map+`ResolveAlias`; stubs only for log/atomicfile/pricing-types/`GetProviderModels` minimax-registry surface), projection = cache `models`/`providers` sections + 20-21 lookups per case (`GetCatalogModalities`+`GetCatalogLimits`); Rust projection replayed the same corpus diff-exact. Fuzz seed 20261229 **255/255 exact** (same generator, fresh seed; hand cases repeat by construction, 240 generated fresh). Go 1.27.5, rust-anything 6.3.0 (analyze: providers package caution/readiness 0; bridge refuses `GetCatalogModalities` pointer return and `SyncModelCatalog` context — projection recording declared, bridged-crate gate not applicable to this stateful unit; repo fmt/clippy/test + exact diff/fuzz are the gate evidence, Jayden's Muse gates). Cargo **235 -> 240 tests**. Landed: `SyncedPricing` gains typed modalities (`"<provider>:<base>"` under every alias spelling, declared-input flags only, non-empty only) + limits (raw provider id -> base, stored when either side positive, other side verbatim incl. negative/zero — recorded Go cache output emits an explicit zero side despite `omitempty` tags, matched); aspects independent of cost; cache `models`/`providers` parse typed (bare key + all-false row kept, Go load parity) and write the Go shape when typed rows exist; `/api/models` overlay (modalities only turn vision/pdf/audio/video on, limits fill unset context/output before 128k/4k defaults, combo per-leaf fold narrowest-wins); doctor line gains `modalities N limits M`; sync success clears raw sections only for aspects the new sync carries. Pricing resolver order, Kilo keying gap, and bounded-memory `RawValue` parse unchanged. Divergences classified: JS delta-only limits (10% tolerance vs registry tables, registry-local filing, last-segment baseId) **not ported** — Go full-limit cache shape/keying is the shipped contract, modality flags agree Go/JS; per-aspect lenient malformed handling (bad modalities/limit object drops+counts that aspect only; Go fails whole sync on type error — excluded from exact corpus, cargo fixtures prove); duplicate base ids document-order first-seen (Go map order nondeterministic — excluded from corpus); MiniMax limits never lent another gateway's numbers unconditionally (Go scopes only unregistered ids via its minimax registry; this router has no minimax registry/lane, strongest/no-lending; corpus minimax cases exact under the stub registry); foreign cache section with no known keys (or non-object rows) stays raw-preserved verbatim and typed rows for that section are discarded — no-clobber preserved, fixture-proven; unknown foreign keys inside a typed Go-shaped section drop on rewrite, as Go load+rewrite drops them; caps/meta views and `/v1/models` do not read the synced snapshot yet (named remainder, avoids recorded-shape/`lib.rs` churn in this unit); doctor labelling addition as prior unit. Snap gate PASS + merged dfeb8f4 (independent diff/tests). Device PASS 2026-12-23 combined batch: /api/models 200, 12 entries, capability fields vision/pdf/audioInput/videoInput present, context/output populated (combos 128000/4096, iceman-free 262144/131072, hy4/tidepool 1048576), hy4-flash-free vision true others sampled false. Observed honesty: real install catalog cache predated this unit (age 4h36m fresh, rows 12984, modalities 0 limits 0) — live synced modalities then unproven — since closed by the cache-schema heal device PASS below (modalities 9688/limits 10035, real cache same); caps shape/context device-proven. |
| Caps/meta + `/v1/models` synced snapshot | Go `internal/providers/capabilities.go`/`caps_detail.go` (`GetCapabilitiesForModel` step 5 overlay, `GetCapabilitiesDetailForModel` catalog-limits fill) + `internal/handlers/dashboard/model_caps.go`/`model_meta.go` + `internal/handlers/chat/models_list.go` @`82f140b`; decolua `open-sse/providers/capabilities.js` @`44e0aa4` (modalities only turn on, catalog limits fill) | **done (bounded)** | Counts up front: recorded **48/48 exact** + fuzz seed 20261235 **206/206 exact** (projection: seeded synced catalog cache via real Go `LoadCatalogFromFile`, `GetCapabilitiesDetailForModel` vision/pdf/audioInput/videoInput/contextWindow/maxOutput for unknown ids; Rust replay of `model_capabilities_value`; evidence `~/workspace/goals/9router-rs-next-unit-with-jayden/scratch-caps-meta`, local only). rust-anything 6.3.0 analyze ready/readiness 67, bridge keeps pointer/any/context exports in Go — projection recording declared, bridged gate N/A as prior catalog units. Landed: caps view reads synced snapshot (vision turn-on, limits fill unset before 128k/4k, custom-row fill, operator caps overrides still win last); meta view vision/audio turn-on + context fill-only (own wins, no 128k default invented); `/v1/models` entries gain Go `capabilities` + `context_length`/`max_completion_tokens` mirrors (+ `thinking_levels` when reasoning), combos narrowest-leaf fold — same overlay as `/api/models` so surfaces cannot disagree. Kilo keying gap preserved exact (kc/kilocode never reach kilo rows, recorded Go parity), MiniMax no-lending unchanged, empty cache defaults unchanged. Divergences: none new; meta context fill is fill-only where Go meta reads custom/registry only (synced snapshot is the declared remainder being closed, own/custom wins). Device PASS 2026-12-24 at `d6bfff8`: seeded schema-v2 cache doctor modalities 1 limits 1 schema current; `/v1/models` 26 entries capability fields on all, big-pickle vision/audio on context 200000 output 32000 (own wins over synced 999000/9999), caps/meta agree (vision/context/output same); real install 25 entries capabilities 25 vision 9 context populated 25, hy4-flash-free vision true context 1048576, real restore health 200. |
| Catalog cache-schema resync (models.dev) | decolua `src/lib/modelCatalog/sync.js` (`syncModelCatalog`/`restoreEtag`, `CATALOG_VERSION=3`) + Go `internal/providers/catalog_sync.go` (`LoadCatalogFromFile`/`SyncModelCatalog`) @`82f140b`/`44e0aa4` | **done (bounded)** | Counts up front: JS decision projection recorded **14/14** (`fileVersion = parsed.v \|\| 1`, `if-none-match` only when `fileVersion === CATALOG_VERSION`; node replay of the real condition, evidence `~/workspace/goals/9router-rs-next-unit-with-jayden/scratch-cache-schema`, local only), cache-shape classification **240/240 exact** (generator seed 20261230, `gen_cases.py` sha256 `dc866ecd0934`) + fuzz seed 20261231 **240/240 exact** against the declared rule via a scratch Rust replay of `CatalogCache::parse_cache`/`needs_schema_resync`; rust-anything 6.3.0 analyze: Go providers caution/readiness 0, JS sync.js ready but async/fs/registry stateful — projection recording declared as prior catalog units, bridged-crate gate not applicable, repo fmt/clippy/test + exact classification/fuzz are the gate evidence. Cargo **240 -> 243 tests**. Gap closed: a pricing-only-era cache (prices present, `models`/`providers` empty, persisted ETag) read modalities/limits 0/0 on device and a 304 would have kept it empty indefinitely. Landed: `schemaVersion` cache extra (current 2; foreign loaders ignore, as `lastError`/`malformed`), detection = stamp absent/older + price rows >0 + typed modality/limit rows 0 + raw sections empty (populated typed or raw-preserved foreign sections exempt — heal never clobbers foreign data; empty cache takes normal first sync), heal sync prompt (2s after serve vs Go 30s) and unconditional (persisted ETag withheld, JS parity; Go never restores the ETag so cannot hit the gap), unsolicited 304 during heal is a named failure retaining the snapshot, success stamps schema 2 (even pricing-only upstream, so no re-detect loop), failure keeps old pricing + absent stamp + persists `lastError`, retry bounded to next boot/24h cadence (no loop), kill-switch off = no sync with doctor `resync pending but sync off`, doctor/log schema honesty (`schema pre-modalities … unconditional resync on serve` / `schema current`), 0600 + bounded-memory parse unchanged. Divergences classified: Rust-native `schemaVersion` instead of JS `v=3` (JS version denotes its delta-limits schema; Rust cache is the Go full shape — claiming v3 would mislabel it to a JS reader sharing the file); content-based detection in addition to the stamp (unversioned populated Go/modalities-era caches do not resync needlessly); 2s heal delay vs JS 60s startup/Go 30s (existing installs heal promptly; bounded once per boot). Local smoke: seeded pre-schema cache doctor labels pre-modalities, serve health ok, exactly one unconditional fetch attempt in 75s, sandbox connect failure retained pricing + persisted lastError + no stamp (live heal success fixture-proven against a local server: ETag withheld, modalities/limits populate, stamp written, restart current, post-heal ETag/304 resumes); live-network heal not claimed from the sandbox. Device PASS 2026-12-23 at `c8aabd9` (combined T1a batch): seeded pre-schema cache doctor `schema pre-modalities … unconditional resync on serve` modalities 0 limits 0 → post-heal `schema current`, rows 12980, modalities 9688, limits 10035, malformed 0, cache `schemaVersion 2`, models sections 9688; real install cache also healed (modalities 9688 limits 10035, fresh), real restore health 200. |
| Keys/auth 1a-i: client-key storage + dashboard CRUD | 9router-go `internal/handlers/dashboard/apikeys*.go` @`82f140b` + vendored `web/` UI contract; decolua/9router @`44e0aa4` clone carries only `open-sse/` (no dashboard `src/`), so Go shapes + UI client govern the three-way | **done (device PASS 2026-12-23)** | Separate `<data_dir>/keys.sqlite3` (0600 pre-created, WAL, `synchronous=FULL`, sidecars 0600), not the activity DB, so the activity rollback can never take credentials; `config.json` untouched. Before every mutation a `VACUUM INTO` numbered 0600 snapshot (`keys.sqlite3.bak.1..3`, retention 3); a failed backup fails the mutation; snapshots coalesce within 60s so a mutation burst cannot rotate away every good backup (newest snapshot at most 60s stale, burst fixture). Secrets minted server-side only: `sk-` + 64 hex from 32 OS-random bytes (`/dev/urandom`, fail-closed; no weak fallback), shown once in create/rotate, stored only as SHA-256 hex + Go `keikey.Mask` display; list always `key: ""` (vendored UI hides reveal, copy errors honestly — checked in `ApiKeysTable`/`keyPresentation`, no fake reveal). No new dependencies: the translator's hand-rolled SHA-256 moved to `router-core::sha256` (FIPS vectors), rusqlite already in tree. Routes match the UI client: bare-array list (`isActive` int), create, delete, bulk delete (per-key partial failure, audit counts only, ids/secrets never logged), toggle (flip/explicit; non-bool `isActive` sets false — Go json/v2 quirk, fuzz-found), rotate (old hash replaced in one statement), name/note edit (caps 100/500 bytes, existence checked before caps, empty-name null-vs-"" parity). `success: true` superset where the UI expects it. **Governance not stored** (Pax silent-lie rule): quota/budget/rate/allowlist/plan/expiry fields on create/policy are an explicit 501 named gap, never accepted-and-ignored; list governance columns read 0/empty, the truth while unenforced. Policy/models/budget/plans/import/reset-quota are 501 named gaps. Caller-supplied secret/id rejected 400 (divergence). Enforcement is 1a-ii; revocation is immediate by construction (`lookup_active` reads the DB every call, constant-time hash compare, no auth cache). Doctor: `keys: N stored, M active` counts only, and an unreadable/corrupt keys DB is a loud `keys: ERROR reading …` line, never `none` (corrupt-file fixture); 1a-ii enforcement must fail closed when the keys DB is unreadable. rust-anything: recorded **209 cases** from the real Go handlers (throwaway copy, seeded temp DB, minted/id/timestamp/display normalized, evidence `~/workspace/scratch-9router-keys1ai` local only), diff **209/209 exact**, gate behavior 209/209 (scratch-crate fmt/clippy/size/runtime checks fail on harness scope, as prior units), fuzz seed 20261224 **397/400** — remainder 3 harness artifacts (Go wrapper `httptest` panic on a newline id, two float64 roundings of >2^53 seed `isActive`). **Pre-login reachability (Pax round-2 blocker, fixed before push)**: bind gate refuses non-loopback binds while auth is off, and every `/api/keys*` route (plus the `/api/plans*` 501 surface) additionally passes `keys::guard` at the actix edge — peer must be loopback (127.0.0.0/8, ::1, v4-mapped; unknown peer fails closed), `Host` must be a loopback/localhost authority (DNS-rebinding), `Origin`/`Referer` when present must match the `Host` authority and `Sec-Fetch-Site` when present must be `same-origin`/`none` (browser-to-loopback CSRF); headerless loopback curl still works for the device probe; refusals are 403 in the existing error envelope; GET list gated identically (fixture matrix: LAN/unknown peer, rebinding/missing/userinfo Host, cross-origin Origin/Referer/Sec-Fetch-Site refused; loopback+same-origin/no-origin allowed). Keys CRUD is therefore loopback-only pre-login; the 1a-iii dashboard session replaces/augments this guard, it does not silently drop the peer check. Hand-rolled SHA-256 kept (no `sha2` in tree; FIPS vectors + differential boundary vectors vs system reference at lengths 1/55/56/57/63/64/65/119/120/127/128/1000 and the `sk-` call-site shape — stated reason no new dependency for one call site). Cargo **214 tests** (27+25+110+52), fmt + clippy `-D warnings` clean. Local probe (isolated data dir, port 20199) 28/28: create→masked list (secret absent)→hash-at-rest/plaintext absent from DB+WAL+backups→0600→rotate (old hash no longer current)→toggle→501 gaps→name/note edit→bulk partial→backups 0600→doctor line→restart persistence→secret absent from log. Binary 13,852,496 vs 13,709,904 pre-unit (+142,592, +1.04%). Guard probe (isolated data dir, port 20199) 12/12: health, headerless loopback list/create, bad-Host GET 403, cross-origin POST 403, Sec-Fetch-Site cross-site 403, same-origin dashboard create, cross-Referer GET 403, masked list, plans bad-Host 403, coalesced single backup, secret absent from log; doctor on a corrupted keys DB prints `keys: ERROR … file is not a database`. Android aarch64 cross-build PASS (NDK r27c recipe, ELF64 PIE `/system/bin/linker64`, 12,987,832 bytes vs 12,854,456 pre-unit). **Device PASS 2026-12-23 ~16:55 WIB (Jayden, Termux, port 20128)**: stale pid handled, start ok, health ok, `GET /api/keys` `[]`, bad-Host 403, cross-origin `Origin` POST 403, create `probe-1ai` shown once, list masked (`key: ""`, `keyDisplay` `sk-a•••d5a4`, `isActive` 1, governance zeros), rotate shown once, toggle false then true, governance `tokenQuota` create 501, `keys.sqlite3`/shm/wal/`bak.1` all `-rw-------`, doctor `keys: 1 stored, 1 active (enforcement in 1a-ii)`, delete ok, list `[]`, health ok. UI reveal/copy and attestation/headSha were not in the pasted output and are not claimed. |
| Keys/auth 1a-ii: `/v1/*` enforcement + attribution | 9router-go `internal/middleware/auth.go` (`RequireApiKey`/`ExtractApiKey`) + `internal/db/dashboard_apikey.go` (`RecordApiKeyUsage`) + `internal/handlers/dashboard/usage_by_api_key.go` @`82f140b`; decolua/9router @`44e0aa4` clone carries only `open-sse/` (no client-key middleware), so Go governs the three-way and `x-goog-api-key` (JS/provider surface) is rejected as a client key, Go parity | **done (device PASS 2026-12-23)** | **Gate rule (Jayden/Pax): stored count > 0 enforces** — a toggled-off key still counts, so enforcement stays and that key answers `Invalid or inactive API key.`; deleting the last key turns auth off again; zero stored keys never locks out an existing install (presented secret ignored, local-no-key bucket). **No loopback exemption** once keys exist. **Route enumeration** (actual actix table; Go's engine group is far larger but these are the only engine lanes this router serves, everything else 404s): `GET/HEAD /v1/models`, `POST /v1/chat/completions`, `POST /v1/messages`, `POST /v1/responses`, `POST /responses` — table-driven fixture 401s each without a key; `/health` + `/api/health` (+OPTIONS) stay public minimal; dashboard `/api/*` unchanged until 1a-iii (keys CRUD loopback guard stays, client keys grant no dashboard access, playground/model-test attribution is the local bucket). Headers: `Authorization: Bearer` then `X-API-Key`, Go precedence incl. empty-Bearer no-fallthrough and non-Bearer fallthrough. **Query keys**: Go accepts `?key=`/`?apiKey=` only on `/stream`-suffixed paths, but no enforced Rust lane has such a path (streaming is the body's `stream: true`), so query keys are accepted only on streaming chat/messages/responses turns and rejected otherwise — ledgered divergence, corpus-tagged. Redaction (Pax blocker): trace logs path without query, activity/errors/doctor/console never carry the secret; probe greps the whole data dir (log/activity/DB) after a stream query-key request — absent. **Absent vs corrupt**: absent keys DB = fresh install, auth off; present-but-corrupt or present-but-owner-unreadable (mode without `0600` owner bits; never silently chmod-repaired) = fail-closed named 503 on every `/v1/*` lane, health still 200; all three fixture+probe tested. Revocation immediate: DB lookup every request, constant-time hash compare, no cache (Go's 5s auth cache deliberately not ported). **401 shapes per lane** with Go messages verbatim: missing/invalid/inactive/expired; unknown vs rotated/revoked/deleted indistinguishable (`Invalid API key.`), no oracle beyond Go; chat/models OpenAI envelope, messages Anthropic envelope, responses `param`/`retryable` envelope; unparseable expiry fails closed as expired (Go), equal-to-now still valid. **Backoff** (new hardening, Go has none): per-IP, 10 failed attempts in a sliding 60s window answer 401, further failed attempts 429 + `Retry-After`; a correct key from the same IP always works and clears the window (no lockout `DoS`); memory bounded at 1024 IPs (expired pruned, oldest-seen evicted); failed auth records no `apiKeyId`, count-only log line. **Attribution**: activity `Event` carries `apiKeyId` + name/display snapshots (deleted-key history stays labeled), A1 SQLite `usageHistory.clientKey` = masked display with id/name in `meta`, `requestDetails` carries the event; stats `byApiKey` buckets per key id (local bucket byte-identical when no key) and `GET /api/usage/api-keys` is real (live/deleted/local buckets, Go item shape; deleted bucket keeps snapshot name, a stated superset of Go's `Deleted key`). **`usedCount`/`lastUsedAt`**: Go coalescing ported — in-memory delta, one UPDATE at most per 5s per key, flushed before list/toggle/rotate/delete, never through the credential `VACUUM INTO` backup (probe/fixture: backup mtime unchanged); crash loses at most one 5s interval of counts. Doctor: `keys: N stored, M active (enforcement on: /v1 requires a key)`. **State-transition warnings (Pax round 2)**: deleting the last stored key (single or bulk) adds a `warning` field (auth now OFF, `/v1` open) + audit log line (counts only); toggling off the last active key adds a `warning` (enforcement stays, `/v1` will 401) + audit line; doctor mirrors it (`WARNING enforcement on but no active key…`); non-last delete/toggle-on shapes unchanged (fixture). The vendored dashboard's typed delete/toggle responses ignore `warning` today — surfacing it in the UI lands with 1a-iii, doctor+API+audit now. UI reveal/copy leg from 1a-i still owed, not claimed. rust-anything: recorded **252 cases** from the real Go `RequireApiKey` (throwaway copy, seeded temp DB, unique secret per case so Go's auth cache cannot cross cases, evidence `~/workspace/scratch-9router-keys1aii` local only), diff **248/252 exact** — remainder 4 tagged divergences (2 zero-seed auth-off, 2 stream-query), gate behavior 248/252 (scratch-crate clippy/ported/size/runtime checks fail on harness scope, as prior units), fuzz seed 20261229 **200/200**. Cargo **223 tests** (27+25+119+52), fmt + clippy `-D warnings` clean. Sandbox probe (isolated data dir, port 20199) **35/35**: no-keys open, create, no-key 401 x5 lanes, health public, bad/x-goog/non-stream-query 401, good-key models 200 (Bearer + X-API-Key), live chat 200, stream query-key live 200, usage-by-key bucket + `usedCount`, toggle-off inactive + still enforced, rotate old 401/new 200, backoff 10x401 then 429 `Retry-After: 60` with correct key still 200, delete-last open + deleted history retained, secret absent from data dir, corrupt DB 503 fail-closed, absent DB auth off. Binary 13,954,512 vs 13,852,496 pre-unit (+102,016, +0.74%). Android aarch64 cross-build PASS (NDK r27c recipe, ELF64 PIE `/system/bin/linker64`, 13,046,200 bytes vs 12,987,832 pre-unit). Pax round 2: push, no blocker (warnings above folded in pre-push). **Device PASS 2026-12-23 (Jayden, Termux)**: CI run 51312287192 success, artifact sha256:881e7367fecf19a24d6ff944b74c78b1a2857906cd6db935ffc6bb3b467e9e3b attestation verified on device; health ok, doctor bind loopback ok, keys none. Probe: preexisting keys 0, no-keys models 200, create 200, no-key 401 on all 5 lanes (secret absent), health 200, bad key 401, good-key models/chat 200, stream query-key 200 (secret absent), secret absent from log, usage bucket `probe-1aii` active with 2 requests. Toggle-off-last returned the warning + doctor `WARNING` 0 active + 401 inactive; toggle-on no warning; rotate old 401 / new 200; delete-last warning (auth OFF) + models 200, deleted history retained inactive, secrets absent from log. Corrupt leg: backup taken first, corrupt DB health 200 / models 503 / doctor `ERROR … file is not a database`; restored health/models 200, doctor keys none, final health ok. Batch caveat (not code): device `gh` lacks `--clobber`, so artifact download must not use it. |
| Keys/auth 1a-iii: dashboard login + bind revisit | 9router-go `internal/handlers/dashboard/auth.go`+`setup.go`+`security.go`+`auth_totp.go`+`settings.go` and `internal/middleware/dashboard_auth.go` @`82f140b`; vendored `web/` UI contract; decolua/9router @`44e0aa4` (client key grants no dashboard — JS sides with Rust over Go) | **done (device PASS 2026-12-23)** | State machine in a separate `<data_dir>/auth.sqlite3` (0600 pre-created, WAL, `synchronous=FULL`, sidecars 0600, numbered 0600 `VACUUM INTO` backups retention 3 coalesced 60s before credential mutations; corrupt/unreadable fails closed: dashboard+login 503, health 200, `/v1` untouched): singleton `dashboard_auth(setup_state, fresh, password_hash)` + `sessions(token_hash, created, expires, last_seen, revoked)` + counts-only `auth_audit`. **No lockout on upgrade**: undecided + existing data (config/keys/activity at first boot) = login off, no wizard, doctor hint; only a genuinely fresh install is wizard-eligible (status `requireLogin:true, authenticated:false`, SPA bounces to `/login`), setup POST loopback-peer + loopback-Host + same-origin only, 4KiB body, `BEGIN IMMEDIATE` conditional update single-winner (concurrent POSTs: one 200 + cookie, loser 403 no cookie, race fixture + probe), skip = decided off + session + warning, password = decided on + session, `advancedMode:false` hides `[plans, jailbreak]` best-effort after the auth commit. **No default password, no `INITIAL_PASSWORD`** (Go `123456` rejected, fixture + probe); passwords Argon2id OWASP `m=19456KiB t=2 p=1` PHC via `argon2` 0.6.0 (latest on crates.io 2026-12-23, pure Rust; new dep tree argon2/password-hash/phc/blake2/getrandom + support crates), hash only in the auth DB, never `config.json`; legacy raw `requireLogin`/`password`/`tokenVersion` ignored, doctor-warned, stripped on next persist. Sessions opaque 256-bit, SHA-256 at rest, DB lookup per request (logout/password-change/toggle/CLI-reset revoke immediately), cap 64 oldest-evicted, cookie `auth_token; HttpOnly; SameSite=Lax; Path=/; Max-Age` from `sessionTimeout` (15m/1h/24h/7d/never, default 24h), `Secure` only on `AUTH_COOKIE_SECURE=true` or loopback-peer `x-forwarded-proto: https`. Gate middleware deny-default `/api/*`: public health/version(+check)/changelog/auth status+login+logout/require-login/setup/tunnel-status/SPA shell; normal dashboard session-only once login is on (401 Go envelope); always-protected (shutdown, version update/shutdown, system restart, security lockouts, auth totp, blocked-ips/oauth auto-import shapes) session-only even login-off with Go's prune/prune-usage/vacuum login-off exception; database export/import session or login-off loopback guard, `x-9r-password` re-verified when a password is set (export header path admitted to the handler Go-style; import header check is a stated hardening); `/dashboard/*` 302 `/login` when gated; uploads gated; unknown `/api/*` 401 gated / 404 open. **Client key never grants dashboard, session never grants `/v1`** (fixture + probe; Go normal-group client-key admission diverged, JS parity). CSRF: mutating dashboard + login/setup/logout requests check Origin/Referer == Host and Sec-Fetch-Site same-origin/none when present (403 cross-origin fixture + probe). Keys guard augmented, peer check not dropped: loopback guard OR valid session + same-origin (LAN dashboard keys CRUD fixture). Login: verify-first backoff 5 fails/60s per peer IP (socket IP only, bounded 1024 IPs), 401 `Invalid password. N attempt(s) left` + `remainingBeforeLock`, then failed attempts 429 + `Retry-After` + generic CLI `resetHint` (only after the lockout threshold — 401s and semaphore-flood 429s carry no hint, fixture-asserted; Pax round 2); correct password always succeeds + clears (Go 429-before-verify diverged); Argon2 verify/hash on `spawn_blocking` under a 2-permit semaphore (excess 429 without verifying, stated); dummy-hash verify on the no-hash path (timing); `GET/POST /api/security/lockouts` real (Go row shape, unlock action, session-only), TOTP GET disabled shape / POST 501, SSO fields 501 named gap (empty profile-form values no-op, `authMode:"password"` only). Settings: real `requireApiKey` (stored keys > 0) / `requireLogin` / `hasPassword` overlay; password change intercepted (protected keys + sessionTimeout refuse first, wrong current 401, empty new 400, first set empty-current only and decides login on, revoke-all + fresh caller cookie); require-login on without a password 400, off = warning field + audit + sessions revoked + cookie cleared, off while non-loopback bound refused 409 naming the bind; unchanged toggle is a no-op (no session churn). Open-access auto-session: while login is off / existing-undecided, a loopback status/require-login read mints a session so always-protected routes work for the operator (SecurityPanel); turning login on / setup / password set revokes auto-sessions, so one can never bypass a later password. Forgotten password: local CLI only `9router-rs auth reset-password [--yes]` (confirm prompt, clears hash, decides off, revokes sessions, audit row, works while the server runs — probe-proven; doctor hint when a password is set; no remote reset endpoint, 404 fixture + probe). **Bind revisit**: non-loopback only with requireLogin on + password set + ≥1 active client key, else refused naming every missing piece, no escape hatch, evaluated in `serve` (the `start --bg` child re-evaluates from the stores; parent fails fast), doctor bind line states mode + plain-HTTP LAN warning (sniffable password/session/keys; tunnel or TLS reverse proxy recommended, no TLS claimed), hostnames rejected (IP literals only), corrupt auth/keys stores refuse non-loopback, runtime delete-last/toggle-off-last-active on a non-loopback bind extends the warning with restart-refusal. rust-anything bridge/record/diff/gate/fuzz over Go `DashboardAuthRecord` (real handlers on a temp DB, handler shapes/status, not crypto): **167 cases, 115 exact, 52 tagged divergences, 0 unexpected** (all 114 parity-tagged exact; divergence classes: open-authenticated 13, existing-undecided 9, setup-state 9, classify-other 16, classify-storage 4, login-fail-remaining-0 1, login-locked 1 — one tagged case also matches); gate behavior 115/167 with harness-scope fails only (scratch fmt, non-unit `SameIdentity`/`NormalizeResetKey` unimplemented + unrecorded, path-dependency size/runtime scan; clippy pass); fuzz seed 20261230 298/763 fresh match, shown mismatches are the non-unit exports, garbage-input `{"status":0}` class aligned. Cargo **235 tests** (26+25+132+52), fmt + clippy pedantic `-D warnings` clean. Sandbox probe (release binary, isolated data) **31/31**: bind refuse naming all pieces, fresh wizard status/setup, concurrent setup race single winner, cookie attrs, first set via Settings, no-session 401 / session 200 real overlay, client-key dashboard 401, session `/v1` 401, CSRF 403, login wrong remaining + right, **login latency median 42.5ms** (5 correct logins, sandbox x86_64; device timing in the batch), logout revoke, change revoke old, CLI reset while running, no remote reset 404, re-set, require-off warning, require-on, secret absent from log + config, bind allow `0.0.0.0` all-set, restart persistence + gate, toggle-off non-loopback 409, plain-HTTP warning logged, doctor auth/bind/reset-hint lines. Binary 14,241,488 vs 13,954,512 pre-unit (+286,976, +2.06%; Argon2id tree + auth/gate code). Android aarch64 cross-build PASS (NDK r27c recipe, ELF64 PIE `/system/bin/linker64`, 13,289,784 vs 13,046,200 pre-unit). Divergences classified: Argon2id vs bcrypt; opaque revocable sessions vs JWT+tokenVersion; no default/`INITIAL_PASSWORD`; existing-undecided login-off vs Go default-on; verify-first backoff vs Go lock-before-verify (5th fail 401 remaining=0 here, 429 in Go); client-key dashboard admission refused (JS parity); database import password-header check; always-protected 401 message drops Go's CLI-token clause (CLI token is a named 501 gap); `tunnelDashboardAccess:false` default (tunnel is a gap); setup GET `status` fresh-only; gate open while undecided (loopback-only bind in that state, SPA bounce drives the wizard); auto-session issuance login-off; first password set decides login on even after a setup skip. Named gaps: TOTP, SSO (OIDC/SAML), CLI token — all 501/auth-gated, never fake-applied. Device PASS 2026-12-23 (Jayden Termux, combined batch at merged main dfeb8f4): bind refuse rc1 naming requireLogin/password/client key, loopback health 200, fresh status requireLogin false authenticated true, setup 200 HttpOnly/SameSite=Lax cookie password absent, no-session settings 401, session settings 200 requireLogin+hasPassword true, create key 200, client-key dashboard 401, session on /v1 401, good key models 200, logout 200 revoked session 401, wrong login 401 remainingBeforeLock 4 no resetHint, Argon2id login latency 123/121/120ms, bind allow rc0 non-loopback health 200, plain-HTTP warning in doctor and log with password/key absent from log, CLI reset rc0 old password 401 status requireLogin false, real data dir restored health 200 auth not set up login off (existing install, no lockout). |
| Keys/auth 1a-iii: dashboard login + bind revisit | 9router-go `internal/handlers/dashboard/auth.go`+`setup.go`+`security.go`+`auth_totp.go`+`settings.go` and `internal/middleware/dashboard_auth.go` @`82f140b`; vendored `web/` UI contract; decolua/9router @`44e0aa4` (client key grants no dashboard — JS sides with Rust over Go) | **done locally, device gate pending** | State machine in a separate `<data_dir>/auth.sqlite3` (0600 pre-created, WAL, `synchronous=FULL`, sidecars 0600, numbered 0600 `VACUUM INTO` backups retention 3 coalesced 60s before credential mutations; corrupt/unreadable fails closed: dashboard+login 503, health 200, `/v1` untouched): singleton `dashboard_auth(setup_state, fresh, password_hash)` + `sessions(token_hash, created, expires, last_seen, revoked)` + counts-only `auth_audit`. **No lockout on upgrade**: undecided + existing data (config/keys/activity at first boot) = login off, no wizard, doctor hint; only a genuinely fresh install is wizard-eligible (status `requireLogin:true, authenticated:false`, SPA bounces to `/login`), setup POST loopback-peer + loopback-Host + same-origin only, 4KiB body, `BEGIN IMMEDIATE` conditional update single-winner (concurrent POSTs: one 200 + cookie, loser 403 no cookie, race fixture + probe), skip = decided off + session + warning, password = decided on + session, `advancedMode:false` hides `[plans, jailbreak]` best-effort after the auth commit. **No default password, no `INITIAL_PASSWORD`** (Go `123456` rejected, fixture + probe); passwords Argon2id OWASP `m=19456KiB t=2 p=1` PHC via `argon2` 0.6.0 (latest on crates.io 2026-12-23, pure Rust; new dep tree argon2/password-hash/phc/blake2/getrandom + support crates), hash only in the auth DB, never `config.json`; legacy raw `requireLogin`/`password`/`tokenVersion` ignored, doctor-warned, stripped on next persist. Sessions opaque 256-bit, SHA-256 at rest, DB lookup per request (logout/password-change/toggle/CLI-reset revoke immediately), cap 64 oldest-evicted, cookie `auth_token; HttpOnly; SameSite=Lax; Path=/; Max-Age` from `sessionTimeout` (15m/1h/24h/7d/never, default 24h), `Secure` only on `AUTH_COOKIE_SECURE=true` or loopback-peer `x-forwarded-proto: https`. Gate middleware deny-default `/api/*`: public health/version(+check)/changelog/auth status+login+logout/require-login/setup/tunnel-status/SPA shell; normal dashboard session-only once login is on (401 Go envelope); always-protected (shutdown, version update/shutdown, system restart, security lockouts, auth totp, blocked-ips/oauth auto-import shapes) session-only even login-off with Go's prune/prune-usage/vacuum login-off exception; database export/import session or login-off loopback guard, `x-9r-password` re-verified when a password is set (export header path admitted to the handler Go-style; import header check is a stated hardening); `/dashboard/*` 302 `/login` when gated; uploads gated; unknown `/api/*` 401 gated / 404 open. **Client key never grants dashboard, session never grants `/v1`** (fixture + probe; Go normal-group client-key admission diverged, JS parity). CSRF: mutating dashboard + login/setup/logout requests check Origin/Referer == Host and Sec-Fetch-Site same-origin/none when present (403 cross-origin fixture + probe). Keys guard augmented, peer check not dropped: loopback guard OR valid session + same-origin (LAN dashboard keys CRUD fixture). Login: verify-first backoff 5 fails/60s per peer IP (socket IP only, bounded 1024 IPs), 401 `Invalid password. N attempt(s) left` + `remainingBeforeLock`, then failed attempts 429 + `Retry-After` + generic CLI `resetHint` (only after the lockout threshold — 401s and semaphore-flood 429s carry no hint, fixture-asserted; Pax round 2); correct password always succeeds + clears (Go 429-before-verify diverged); Argon2 verify/hash on `spawn_blocking` under a 2-permit semaphore (excess 429 without verifying, stated); dummy-hash verify on the no-hash path (timing); `GET/POST /api/security/lockouts` real (Go row shape, unlock action, session-only), TOTP GET disabled shape / POST 501, SSO fields 501 named gap (empty profile-form values no-op, `authMode:"password"` only). Settings: real `requireApiKey` (stored keys > 0) / `requireLogin` / `hasPassword` overlay; password change intercepted (protected keys + sessionTimeout refuse first, wrong current 401, empty new 400, first set empty-current only and decides login on, revoke-all + fresh caller cookie); require-login on without a password 400, off = warning field + audit + sessions revoked + cookie cleared, off while non-loopback bound refused 409 naming the bind; unchanged toggle is a no-op (no session churn). Open-access auto-session: while login is off / existing-undecided, a loopback status/require-login read mints a session so always-protected routes work for the operator (SecurityPanel); turning login on / setup / password set revokes auto-sessions, so one can never bypass a later password. Forgotten password: local CLI only `9router-rs auth reset-password [--yes]` (confirm prompt, clears hash, decides off, revokes sessions, audit row, works while the server runs — probe-proven; doctor hint when a password is set; no remote reset endpoint, 404 fixture + probe). **Bind revisit**: non-loopback only with requireLogin on + password set + ≥1 active client key, else refused naming every missing piece, no escape hatch, evaluated in `serve` (the `start --bg` child re-evaluates from the stores; parent fails fast), doctor bind line states mode + plain-HTTP LAN warning (sniffable password/session/keys; tunnel or TLS reverse proxy recommended, no TLS claimed), hostnames rejected (IP literals only), corrupt auth/keys stores refuse non-loopback, runtime delete-last/toggle-off-last-active on a non-loopback bind extends the warning with restart-refusal. rust-anything bridge/record/diff/gate/fuzz over Go `DashboardAuthRecord` (real handlers on a temp DB, handler shapes/status, not crypto): **167 cases, 115 exact, 52 tagged divergences, 0 unexpected** (all 114 parity-tagged exact; divergence classes: open-authenticated 13, existing-undecided 9, setup-state 9, classify-other 16, classify-storage 4, login-fail-remaining-0 1, login-locked 1 — one tagged case also matches); gate behavior 115/167 with harness-scope fails only (scratch fmt, non-unit `SameIdentity`/`NormalizeResetKey` unimplemented + unrecorded, path-dependency size/runtime scan; clippy pass); fuzz seed 20261230 298/763 fresh match, shown mismatches are the non-unit exports, garbage-input `{"status":0}` class aligned. Cargo **235 tests** (26+25+132+52), fmt + clippy pedantic `-D warnings` clean. Sandbox probe (release binary, isolated data) **31/31**: bind refuse naming all pieces, fresh wizard status/setup, concurrent setup race single winner, cookie attrs, first set via Settings, no-session 401 / session 200 real overlay, client-key dashboard 401, session `/v1` 401, CSRF 403, login wrong remaining + right, **login latency median 42.5ms** (5 correct logins, sandbox x86_64; device timing in the batch), logout revoke, change revoke old, CLI reset while running, no remote reset 404, re-set, require-off warning, require-on, secret absent from log + config, bind allow `0.0.0.0` all-set, restart persistence + gate, toggle-off non-loopback 409, plain-HTTP warning logged, doctor auth/bind/reset-hint lines. Binary 14,241,488 vs 13,954,512 pre-unit (+286,976, +2.06%; Argon2id tree + auth/gate code). Android aarch64 cross-build PASS (NDK r27c recipe, ELF64 PIE `/system/bin/linker64`, 13,289,784 vs 13,046,200 pre-unit). Divergences classified: Argon2id vs bcrypt; opaque revocable sessions vs JWT+tokenVersion; no default/`INITIAL_PASSWORD`; existing-undecided login-off vs Go default-on; verify-first backoff vs Go lock-before-verify (5th fail 401 remaining=0 here, 429 in Go); client-key dashboard admission refused (JS parity); database import password-header check; always-protected 401 message drops Go's CLI-token clause (CLI token is a named 501 gap); `tunnelDashboardAccess:false` default (tunnel is a gap); setup GET `status` fresh-only; gate open while undecided (loopback-only bind in that state, SPA bounce drives the wizard); auto-session issuance login-off; first password set decides login on even after a setup skip. Named gaps: TOTP, SSO (OIDC/SAML), CLI token — all 501/auth-gated, never fake-applied. Device gate pending (fish batch drafted: dispatch + headSha-vs-pushed-main check + watch + download pre-cleared dir, no `--clobber`, attestation, setup/login/bind/CLI-reset legs, in-script generated password never echoed, Argon2id latency timing, restore via reset + probe-key delete + loopback restart). |
| T1a tokensaver (style savers) | Go `internal/tokensaver/{prompts,caveman}.go` + `handlers/dashboard/tokensaver.go` `HandleTestCaveman` + `handlers/shared` caveman scopes + `handlers/chat/fallback_tokensaver.go` order @`82f140b`; decolua `open-sse/rtk/{caveman,ponytail,systemInject}.js` @`44e0aa4` | **done (device PASS; level nit closed in `pax/caveman-level-persistence`)** | Counts up front: recorded **304/305 exact** (hand inputs; sole remainder Go `InjectSystemPromptClaude` panics on a `null` body — Rust leaves it untouched, fail-safe divergence), fuzz seed 20261224 **904/905 exact** (600 fresh + hand; same panic remainder), cargo **240 -> 246 tests** (+1 RTK-gap fixture in the blocker-fix round), fmt/clippy pedantic all-targets `-D warnings` clean, doctor + serve smoke (`/health` ok, caveman/test preview + compress 72.7% saved, sample absent from log, wenyan level persists). rust-anything 6.3.0 bridge scaffolded the whole tokensaver package (34 exports incl. RTK = T1b and custom-prompt/REA/headroom surfaces out of T1a scope) and refused `ShouldBypassCaveman` (`any` arg); gate therefore fails on the unported out-of-scope exports (declared refusal), so the unit recording runs the real Go files verbatim in a throwaway copy (stubs only RTK/Repo/handlerutil envelope/`marshalBody`; scopes verbatim with settings type adapted), evidence local only. Landed `router-server::tokensaver`: caveman lite/full/ultra + wenyan trio + Indonesian trio, ponytail, ADHD (Go-only, no JS counterpart) prompts verbatim; injection chat/responses/instructions + Claude slot (cache-breakpoint and Claude-Code-identity placement recorded; live lane is chat-shaped after lowering); auto-clarity bypass (last-3 turns); input-prompt compression EN+ID with preserve keywords; caveman scopes (key/model, longest wildcard); `X-9Router-Token-Saver` opt-out; applied once per request in Go persona order before combo custom-prompt prefix. `POST /api/tokensaver/caveman/test` (dashboard-gated: session when login on + CSRF; sample never logged); RTK `POST /api/tokensaver/rtk/test` + `GET /api/tokensaver/rtk/filters` are explicit dashboard-gated 501 named gaps in Go's error envelope (message naming RTK/T1b, payload capped and dropped unread, client key never grants, fixture `rtk_gap_routes_dashboard_gated_501`) until the T1b engine lands — gate-blocker fix round after the routes initially 404'd, no ponytail/ADHD test endpoint (none in UI), antislop config-only, REA/Persona/Headroom out. Wenyan levels now survive settings write + flat/nested config read (were silently rewritten to full). Divergences classified: `cavemanInputMode` toggle governs input compression (Go compresses whenever caveman is on and never reads the toggle — operator-intent divergence), `cavemanMode` stored but dead in Go and here, member order preserved vs Go sorted re-marshal, `regex` 1.13.2 added latest for RE2 pattern parity. Snap gate PASS (RTK-501 blocker fixed in `b48a22c`), merged `2db05d1`. Device PASS 2026-12-23 at `c8aabd9`: defaults caveman off/full inputMode unset, caveman preview 200, compress 16→8 tokens saved 50.0%, RTK test+filters explicit 501 marker absent, wenyan-ultra set+persisted, caveman/bypass/inputMode chats 200, sample marker absent from log, real restore health 200. **Level nit closed (Pax, `pax/caveman-level-persistence`, Rust-native persistence bug, hand-written fixture-proven, no ported logic touched):** root cause was dual representation — settings write lands nested `plugins.caveman.level` but left the stale flat `cavemanLevel=wenyan-ultra` (written by the previous save's C1 expansion) in raw, and persist expands nested→flat only when flat is absent (canonical-wins), so the stale flat shadowed PUT `full` across restart. Fix: written toggle fields (and wholesale nested `plugins` update fields) drop their stale flat twins (case-folded) in `settings_write`; untouched fields keep flat as effective; C1 canonical-wins migration for legacy files unchanged. Fixture `caveman_levels_round_trip_put_restart` round-trips all levels (lite/full/ultra/wenyan-lite/wenyan/wenyan-full/wenyan-ultra, full twice) PUT→persist→reload+settings view with `cavemanInputMode` flipping; reproduced pre-fix (`full` read back `wenyan-ultra`). Device re-probe owed: PUT full+inputMode, restart, read full. |
| Guardrails log-only (inbound detectors + policy CRUD + audit logs/stats) | Go `internal/guardrails/{types,detectors,engine,resolver,middleware,switch,secret_gate}.go` + `handlers/dashboard/guardrails.go` + `internal/db/guardrails.go` + `handlers/guardrail_audit.go` @`82f140b`; decolua @`44e0aa4` has no guardrails counterpart (Go-only feature), Go governs | **done (device PASS 2026-12-23)** | Counts up front: recorded **420/420 exact** (hand branches + 240 generator seed 20261232 deduped; generator `gen_cases.py` sha256 `1e6482a6…`, evidence local `scratch-guardrails`), fuzz seed 20261233 **424/424 exact**, cargo **250 -> 257 tests**, fmt/clippy pedantic all-targets `-D warnings` clean, doctor + serve smoke pass. rust-anything 6.3.0 analyze (caution, readiness 0) + bridge: only `HasSecretShape`/`StrictestAction` bridgeable, engine/store/handler exports refused (pointer/interface/`any`/context), so projection recording declared: real Go guardrails + dashboard handler files verbatim in a throwaway copy (stubs only in-memory db Repo mirroring SQL semantics, handlerutil envelope, uuid mint, middleware key stub; findings sorted in projection — Go map-walk order is nondeterministic), Rust replay diff-exact under declared normalizations (action clamped to `log_only`, minted id/timestamps placeholdered, `effectiveAction` dropped, policy/log arrays stable-sorted); bridged-crate gate N/A. Landed `router-server::guardrails`: PII (email/public-IPv4/NIK+card Luhn/IBAN mod-97/PEM), injection (ignore-previous/role-override/DAN/system-leak/safety-bypass), secrets (provider keys/bearer/labelled, openai-vs-anthropic/openrouter gate, label-keeping redaction) + custom patterns (name-keyed replacement), single-detector names widen to groups, resolver last-wins global->provider->model->apikey skipping malformed rows; policy CRUD + logs + stats at Go routes/shapes (unique scope 409 with Go's unmapped-code envelope, enabled-only lists, limit/days clamps, UTC-midnight stats window) over separate 0600 WAL `guardrails.sqlite3` (Go tables/index); inbound tap on chat/messages/responses after auth (global+apikey resolution, Go middleware target parity), JSON-object bodies only, 8MiB scan cap. **Log-only clamp**: configured warn/mask/block stored verbatim, reported honestly (`effectiveAction: "log_only"` on policy views, clamp note in audit reason), never mutates (byte-identical body) and never blocks; outbound/mask/block are named remainders. `guardrailsEnabled` typed in settings view, default **false** (opt-in divergence from Go default-on/UI absent-true, so no findings are recorded on an install that never asked); only explicit true/`"true"`/`"1"` enables. Matched text never logged: findings carry detector/entity/span/severity/redaction label only (smoke-grepped), audit best-effort fail-open, store-open failure 500s dashboard routes and skips the tap. Divergences classified: default-off switch (above), audit row carries requested `model` (Go inbound target leaves it empty — operator-useful, stated), custom-pattern validation compiles with Rust `regex` (RE2-only spellings Go accepts may refuse; no lookahead either side), disabled policies invisible in lists (Go enabled-only parity — re-enable via PUT by id), chain-scope policies stored but never resolved inbound (Go resolver has no chain link). Device PASS 2026-12-23 (attested artifact @`2cd0ca9`, isolated data): `guardrailsEnabled` default false; global block policy created with `effectiveAction: log_only`; chat while disabled 200 with 0 logs; enabled seeded chat (synthetic email + fake key) 200, exactly 1 log row `email,openai_key` / `log_only` / high with clamp reason, matched text absent from logs and the entire data dir, stats counted it; disable stopped new rows. Same batch closed the T1a level nit: caveman `wenyan-ultra`/`full`/`lite` each PUT then restart read back exact; real install restored health 200. |
| T1b tokensaver RTK | Go `internal/tokensaver/{rtk,filters,compress,preserve,base64_blob,build_go,build_cpp,build_ninja,hexdump,npm_ls,test_coverage,git_diff_lockfile,devserver_requests}.go` + 68 embedded `filters/*.json` + `handlers/dashboard/tokensaver.go` `HandleTestRTK`/`HandleGetRTKFilters` @`82f140b`; decolua `open-sse/rtk/` @`44e0aa4` three-way (normalize stage, Read-tool exemption, `DISABLED_FILTERS`, raw cap align; JS has no test/filters endpoint and a smaller catalog — Go catalog + dashboard contract govern) | **done (device PASS-with-anomaly 2026-12-23)** | Counts up front: recorded **378/378 exact** (every filter's inline tests x command/content/numbered-40/repeat-30 + hand specials: build lanes go/gcc/ninja, coverage pytest+istanbul, hexdump, base64 data/bare/content-only, lockfile diff, devserver, npm-ls, pytest/go-test verbatim, ANSI/CR/BOM normalize, structured-JSON + HTTP-exchange guards, char truncation incl. multibyte, intensity/category/filter-off/dedup variants, messages shapes chat/Responses/Claude + protected/error/small/null, handler config-wholesale/settings-overlay/invalid-JSON, catalog configs), fuzz seed 20261234 **618/618 exact** (378 + 240 fresh line-soup), cargo **258 -> 261 tests** (+3 RTK unit; T1a 501-gap fixture replaced by real-engine gate fixture), fmt/clippy pedantic workspace all-targets `-D warnings` clean, doctor + serve smoke (fresh dir: health ok, rtk/test git-status 94.2% saved matchedFilter git-status, filters 68, invalid JSON 400, sample marker absent from serve log). rust-anything 6.3.0 analyze caution/readiness 0 (4659 lines, 40 exports); bridge scaffolded 34 exports and refused `ShouldBypassCaveman` (`any`), `CompressMessagesWithConfig` (variadic), `LoadFilters`/`IsFilterEnabled`/`MatchFilter`/`ApplyRTKFilter` (pointer `*RTKFilter`) — declared projection recording: real Go RTK files + dashboard handler verbatim in a throwaway copy (stubs only caveman surface, handlerutil envelope, Repo/Settings/TokenSaver fields the handler reads), evidence local synthetic only, bridged-crate gate N/A as T1a/guardrails. Landed `router-server::rtk` + 68 filter JSONs vendored verbatim (`rtk_filters/`): detailed pipeline in Go stage order (dedup -> trim/normalize/category -> test-failures-verbatim -> build lanes claimed/30%-save -> coverage -> hexdump -> filter match command/content/generic with disabled-content set + minLines vs original -> category fallbacks -> normalized fallback -> base64-blob -> char truncation), filter engine (stripAnsi/matchOutput/drop/include+severity-bypass/collapse/dedup/smart-truncate with preserved diagnostics/onEmpty), messages walk (chat tool / Responses function_call_output / Claude tool_result, protected + error results skipped, >500-byte text only, command resolved from tool-call arguments), wired into chat ahead of T1a style savers when `plugins.rtk` enabled and no `X-9Router-Token-Saver` bypass (Go `applyTokenSavers` order); `POST /api/tokensaver/rtk/test` + `GET /api/tokensaver/rtk/filters` real dashboard-gated engine replacing the T1a 501s (session when login on, CSRF, client key never grants, route payload cap 2MiB+256KiB retained, sample answered never logged/persisted, invalid JSON Go 400 envelope). Bounds: filter regexes compile once per process, work linear in input per matched pattern, nothing retained; defaults/all-off byte-identical (plugin off by default, unchanged bodies untouched). Divergences classified: RTK default **off** vs Go settings default on (zero-config plugin toggle, pre-existing config_store decision); member order preserved vs Go sorted re-marshal (T1a precedent); intensity via plugin level lite/full/ultra = minimal/standard/aggressive with raw `rtk*` fields for the rest; RTK category-stats/activity `tokensSaved` remainder closed 2026-12-24 (`snap/rtk-stats` `cce75c5`, Pax gate PASS, merged `6e7801d`, device PASS 2026-12-24): per-filter counts keyed by matched filter id (Go `RTKCategoryCounts`, count only when a named filter shortened a leaf with savings), whole-body len/4 `tokensSaved` + `rtkOriginalTokens` on the main/judge activity row only (fusion legs zero, no double count; error rows carry it as Go failure rows do), JSONL/SQLite round-trip, compression analytics + usage `totalTokensSaved` + doctor suffix aggregated counts-only; scope RTK only (caveman input unmeasured in Go too; dedup/compact/headroom not implemented), per-filter ceil/4 sum need not equal whole-body floor total (both Go estimators); REA/dedup/compact/safe-cleanup/injection-guard/Headroom stay out (separate toggles). Device PASS-with-anomaly 2026-12-23 at `9e3c961`: filters 68 incl. `git-status`, rtk/test matched `git-status` saved 92.7% (orig 357 → comp 26 tokens), chats 200 off/on/bypass/disabled, sample marker absent from log, real restore health 200. **Anomaly closed 2026-12-24 at `4d741ce`:** fresh isolated settings had read `rtkEnabled: true` / intensity `standard` (legacy bansos import seeded rtk on; unknown `serena` entry bailed the exact-seed fix and doctor persisted the RTK-on marker). Device re-probe PASS: doctor `plugins: all off`, migrated known-5 plugins rtk false, `serena` absent config/settings, fresh `rtkEnabled: false`, explicit true restart-preserved, real restore 200. **RTK stats device PASS 2026-12-24 at `6e7801d`:** fresh/off compression 0/0 no `byRtkCategory`, fresh usage `totalTokensSaved` absent; RTK on chat 200 → compression req 1 saved 1753 (byMode rtk avg 96%), `git-branch` count 1 outputs 1 category saved 1702, usage `totalTokensSaved` 1753 matches; bypass chat unchanged req/saved/count; doctor suffix `rtk tokensSaved 1753 [git-branch:1702]`, marker absent data dir, real restore health 200. |
| Guardrails follow-ups + RTK view nit | Rust-native hardening (Snap declaration; no ported logic touched, hand-written fixture-proven, rust-anything record/diff N/A) | **done (device PASS 2026-12-24; RTK anomaly closed at `4d741ce`)** | Doctor line (`guardrails: off/on (log-only; warn/mask/block clamped)`, policies enabled/stored, audit logs, retention + scope note; read-only, no matched text/config). Audit retention bounded: rows older than 90d pruned and newest 10,000 kept, best-effort/fail-open on insert + serve-open (count-only log). Policy views add `scopeNote` (inbound resolves global + apikey only; provider/model/chain stored, not resolved inbound — Go resolver parity). Security panel honesty: warn/mask/block hints + enforcing/scanning-responses text now say stored/effective log-only, never masks/blocks; scope hints + policy rows surface effectiveAction/scopeNote; guardrails toggle defaults false matching typed opt-in. RTK anomaly root cause: settings API already read `rtkEnabled: false` fresh (fixture `settings_view_rtk_default_false_matches_effective`), the TokenSaver RTK component defaulted `$state(true)` and read `!== false`, so the view showed Active/standard while doctor/effective were off; component now defaults false and reads `=== true`. Fixtures: retention aged/edge/new prune + doctor line, settings fresh false; cargo 261 -> 263, fmt/clippy all-targets `-D warnings` clean, doctor/serve smoke (fresh settings rtkEnabled/guardrailsEnabled false, provider policy scopeNote, log-only row marker absent, aged row pruned on restart; chat 502 sandbox upstream, not guardrail-blocked). Web check not run locally (no node_modules; CI builds bundle). Device PASS 2026-12-24 at `4c68cdc`: doctor guardrails line exact (off, log-only clamp, policies 0 enabled/0 stored -> 1/1 after provider policy, audit logs 0, retention 90d/max 10000, inbound global+apikey scope note), provider policy `effectiveAction: log_only` + `scopeNote` exact, RTK true/false PUT -> restart read exact both directions, real restore health 200. **RTK anomaly NOT closed:** fresh isolated device settings read `rtkEnabled: true` / intensity `standard` and doctor `plugins: rtk/full` (want false/all off), while sandbox fresh API read false and gate smoke both directions exact — sandbox/device discrepancy then open; root-caused (legacy bansos import + unknown `serena` bailing exact-seed check, doctor-persisted marker) and closed device PASS 2026-12-24 at `4d741ce` (all off, serena absent, explicit true preserved). |
| Guardrails follow-ups + RTK view nit | Rust-native hardening (Snap declaration; no ported logic touched, hand-written fixture-proven, rust-anything record/diff N/A) | **done (device PASS 2026-12-24 at `4d741ce`, RTK anomaly closed)** | Doctor line (`guardrails: off/on (log-only; warn/mask/block clamped)`, policies enabled/stored, audit logs, retention + scope note; read-only, no matched text/config). Audit retention bounded: rows older than 90d pruned and newest 10,000 kept, best-effort/fail-open on insert + serve-open (count-only log). Policy views add `scopeNote` (inbound resolves global + apikey only; provider/model/chain stored, not resolved inbound — Go resolver parity). Security panel honesty: warn/mask/block hints + enforcing/scanning-responses text now say stored/effective log-only, never masks/blocks; scope hints + policy rows surface effectiveAction/scopeNote; guardrails toggle defaults false matching typed opt-in. RTK view component defaulted `$state(true)`/`!== false` (fixed false/`=== true`), but device re-probe showed that was not the whole anomaly: fresh isolated API `rtkEnabled: true` standard + doctor `plugins: rtk/full`, while sandbox fresh read false. Root cause reproduced locally: a fresh data dir under a HOME with `~/.bansos/config.json` triggers C1 legacy import, and the bansos seed `plugins` (rtk enabled/full, rest default — bansos RTK-on default) imported verbatim, turning RTK effectively on; sandbox HOME had no bansos config, hence false. Fix (`pax/rtk-default-off`, Rust-native): legacy import rewrote only the exact seed shape to rtk off — device re-probe at `ed736bc` still read true because the real bansos shape carries a `serena` entry (unknown entry = non-seed = verbatim) and doctor-first import persisted it. Broadened (`pax/rtk-default-off2`): legacy import forces all KNOWN plugin toggles off in the persisted migrated file regardless of representation (nested bool/level-only, flat `*Enabled`, uppercase keys, `settings`-nested; levels/intensities survive) and drops unknown plugin entries entirely — nested, flat (`serenaEnabled`/`serenaLevel`), and under `settings` — since `serena` is not bundled in 9router/9router-go (Jayden); the drop is logged (`unknown legacy plugin(s) dropped …`), known non-plugin toggles (e.g. `guardrailsEnabled`) are kept. Already-migrated installs heal: unknown entries always dropped, known toggles forced off only when canonical nested `plugins` still matches a bansos backup (marker present; dashboard saves expand nested to flat, manual nested edits differ from backup — both explicit canonical, preserved; canonical with no marker untouched, unknown entries included). `normalize_plugins` folds plugin names like flat keys. Local evidence before push (Jayden double-check): exact device shape reproduced doctor-first pre-fix (`plugins: rtk/full`, migrated file rtk true); post-fix every variant fresh isolated doctor-first then serve reads doctor `plugins: all off` + `/api/settings` all toggles false, persisted file toggles off and `serena` absent; canonical explicit true and no-marker unknown entries preserved. Fixtures `legacy_import_all_plugin_toggles_off_variants` + `legacy_migrated_heal_and_canonical_preserved`. Fixtures: retention aged/edge/new prune + doctor line, settings fresh false; cargo 261 -> 263, fmt/clippy all-targets `-D warnings` clean, doctor/serve smoke (fresh settings rtkEnabled/guardrailsEnabled false, provider policy scopeNote, log-only row marker absent, aged row pruned on restart; chat 502 sandbox upstream, not guardrail-blocked). Web check not run locally (no node_modules; CI builds bundle). Device PASS 2026-12-24 at `4d741ce`: doctor fresh legacy migrated + `plugins: all off`, migrated plugins known 5 (adhd/antislop/caveman/ponytail/rtk all `enabled: false`, level full), `serena` absent from migrated config and settings, fresh `rtkEnabled: false`, explicit PUT true survived restart, real restore health 200. |
| Guardrails inbound enforcement slice 1 | Go `internal/guardrails/{engine,middleware,detectors,resolver}.go` @`82f140b` (local clone verified at pin; mask-restore #2189 + reversible privacy placeholders NOT ported) | **done (device PASS 2026-12-24 at `459b99c`; Pax gate PASS at `546ab68`)** | Jayden accepted 2026-12-24: inbound warn audit-only (Go parity, no client signal, traffic byte-identical) / mask `[REDACTED]` keep-label + custom replacement / block 400 OpenAI envelope `{"error":{"message":"Request blocked by a configured guardrail policy.","type":"invalid_request_error","code":"bad_request"}}` identical on chat/messages/responses/`/responses`/playground (playground shares inbound path, global only, no apikey identity); global+apikey replace-not-merge resolution unchanged; `guardrailsEnabled` default off, stored warn/mask/block enforce immediately when on (doctor + CHANGELOG flag); fail-open oversize/non-JSON/non-object/store-error forward unscanned, audited `action:fail_open` with named reason where a policy resolved and store writable (store-error/unavailable: server-log audit only), never matched text; mask string values only, keys unmasked (key-only audited-not-masked, label-spanning flat), nested tool content masked, top-level structural `model`/`stream`/`id`/`previous_response_id`/`user` excluded from scan+mask (divergence: Go masks `model`; nested model/id still scan), overlap merge widest-at-start + union (divergence: Go can leave partial-overlap tail); unmutated/no-policy/log_only/allow/off/warn forward original bytes (no re-marshal); audit records real action, `effectiveAction` = configured for global/apikey and `stored_not_resolved` for provider/model/chain, scopeNote/UI/doctor state inbound enforcing + outbound/streaming/provider/model/chain deferred; block returns before parse/provider/activity (no activity row, guardrail audit only). Evidence: recorded Go-shape mask cases transcribed from pin source as projection tests (no Go/rust-anything toolchain in this env to execute recording — stated, not claimed executed) `mask_recorded_go_shapes` (value/keep-label/label-spanning/key-only/nested-tool/structural/custom/overlap), deterministic fuzz 240 cases `mask_fuzz_invariants` (masked output contains no matched span, clean payloads unmutated), cargo 287 -> 289, fmt + clippy all-targets `-D warnings` clean pinned 1.100.1, fresh isolated serve smoke: default off + block-policy-while-off pass-through 0 logs; enabled block exact 400 envelope x5 lanes, 5 block audit rows, activity total unchanged 2->2; warn/log_only/mask/allow pass-through downstream (unknown-model 400, not guardrail) with warn/log_only/mask audit rows per lane incl. messages tool content, allow none; non-JSON fail-open audited; provider policy `stored_not_resolved`; marker absent data dir + serve log; doctor line enforcing/fail-open/scope exact. Mask upstream-sees-redacted proven at engine+lane-substitution level (unit masked payload + `guardrails_apply` body replacement before parse); no local mock upstream exists (localUpstreams dormant, Zen URL const), so upstream-saw-`[REDACTED]` remains unproven. **Device PASS 2026-12-24 at `459b99c`** (attested android artifact, isolated data dir, legacy bansos import dropped `serena` + plugin toggles off as before): fresh `guardrailsEnabled` false, block policy created `effectiveAction: block`; disabled chat 200 (not guardrail envelope) with 0 logs; enabled block exact 400 envelope on chat/messages/responses, activity total unchanged 1->1, audit `{'block': 3}` with email detector, marker absent data dir; warn chat 200 audit warn 1, mask chat 200 audit mask 1 marker still absent, log_only chat 200 audit log_only 1; allow chat 200 logs unchanged; disabled-again false, chat 200 logs unchanged, marker absent final; real install restored health 200. Mask device leg proves 200 + audit + marker-absent only, not upstream receipt of `[REDACTED]`. **Pax gate should-fix (explicit): recorded Go shapes were transcribed from pin source, NOT executed against Go (no Go toolchain in env) — next guardrails unit must execute the Go recording (rust-anything record/diff vs pin `82f140b`) and reconcile any drift before outbound/streaming slices build on these shapes.** |
| Guardrails outbound enforcement (non-stream) + executed Go recording | Go `internal/guardrails/{engine,outbound,context,resolver}.go` + `handlers/chat/guardrails_outbound.go` @`82f140b` (clone verified at pin; mask-restore #2189, reversible privacy placeholders, response-schema guardrail, streaming hold-back NOT ported) | **done — Pax gate PASS, device PASS 2026-12-24 at `c370f1f`** | Jayden+Pax criteria 2026-12-24: chat/messages/responses/`/responses`/playground NON-STREAM warn audit-only (byte-identical) / mask `[REDACTED]` keep-label+custom / block 451 exact Go envelope `{"error":{"message":"Response blocked by a configured guardrail policy.","type":"guardrail_error","code":451}}` all lanes, non-retryable by construction (scan once on final reply in `forward_chat` after every combo/fusion attempt; legs not scanned individually, judge/main reply scanned once); streaming untouched + unscanned, no audit, named UI/doctor/scopeNote; resolution global->model->apikey replace-not-merge on requested model identity (Go `guardrailTarget` parity), provider/chain `stored_not_resolved`, model view effectiveAction=configured; one-action policy inbound+outbound; default off/disabled no scan, defaults/no-policy/log_only/allow/warn unmutated byte-identical (original reply bytes kept, normalization only for scanning: forced-stream SSE folds + responses-wire decodes to chat shape, mask rewrites that shape, lanes render wire shape from it); mask string values only, keys unmasked, outbound top-level structural exclusion `id/object/model/status/type/role/created/created_at/system_fingerprint/service_tier/stop_reason/previous_response_id/user/stream` (nested content/tool/id/model/type/status still scan; chat `finish_reason` nests and scans), overlap reuse engine; plain-text buffered bodies scan as text (Go `ScanResponseBody` parity, stronger than fail-open), oversize/store fail-open audited direction outbound, upstream error replies unscanned; matched text never audit/log/activity/data-dir; activity/cost truthful: blocked turn = error row status_code 451 finish_reason `guardrail_blocked` retaining provider usage/cost + fusion legs, mask/warn ok row usage/cost unchanged, pricing unchanged; inbound regression unchanged (existing tests + smoke). **Go recording EXECUTED** (closes inbound Pax should-fix): Go 1.27.5 (latest stable, sha256-verified tarball in workspace toolchains, no /tmp) harness over pinned `NewEngineWithCustom`+`ScanJSON`/`ScanResponseBody`, 19 cases (chat/anthropic/responses/tool-args mask, block/warn/log_only/allow/clean, keep-label, label-spanning, key-only, custom, inbound request, empty action, plain-text mask/block, multi-detector, structural-model): **18 exact** (action + finding detector/spans + mutated output) replayed in `go_recording_executed_cases`, **1 tagged divergence** structural-model (Go masks top-level id/model with 2 findings; Rust exclusion 0 findings). Harness file removed from ref clone after recording (clone clean). Evidence: cargo 289 -> 291 (+2: recording replay, outbound resolution/audit/verdicts incl. model-over-global, apikey-over-model, plain-text mask, oversize fail-open audit, direction/model audit fields, marker absent logs), fmt + clippy workspace all-targets `-D warnings` clean pinned 1.100.1, fuzz invariants unchanged (240 mask cases). Fresh isolated serve smoke (custom pattern `OUTBOUND-\d+`, prompt never contains the assembled marker so inbound cannot fire first): fresh off, block policy created effectiveAction block + new scopeNote; disabled chat 200 marker in reply, 0 outbound logs; enabled block chat exact 451, outbound audit block, usage total 1->2 with request-details error row tokens prompt 21/completion 7 retained cost 0 (free lane); streaming under block 200, outbound audit unchanged (unscanned); warn 200 marker present audit warn; mask 200 marker absent `[MARKER]` present audit mask; log_only 200 marker present audit log_only; allow 200 marker present no new audit; block messages + responses exact 451; final outbound audit 6 rows (3 block/warn/mask/log_only); marker absent entire data dir; doctor line outbound/streaming/scope exact. Limits: streaming marker split across SSE chunks in smoke (unscanned proven by audit-unchanged + code gate, not marker visibility); mask upstream leg N/A outbound (client-visible `[MARKER]` proven). Pax gate PASS `c3515c7`, merged main `c370f1f`. **Device PASS 2026-12-24 at `c370f1f`** (Jayden, Termux, attested artifact, isolated data): first probe invalid — device model never echoed the `OUTBOUND-12345` marker (all legs 200, marker absent even disabled/warn, audit `{}`), so outbound was unproven, not failed; deterministic rerun locally validated first (custom pattern `(?i)\bok\b` -> `[MARKER]`, prompt asks for the two letters without the literal word so inbound cannot fire): fresh `guardrailsEnabled` False, disabled chat 200 `ok` outbound logs `{}`; enabled block chat exact 451, audit block 1, activity total 1->2, error-row usage retained; streaming under block 200 audit unchanged (unscanned); warn 200 `ok`, mask 200 `[MARKER]` ok absent, log_only 200 `ok`, allow 200 logs unchanged; block messages + responses exact 451; final outbound audit block 3 / warn 1 / mask 1 / log_only 1, inbound audit rows 0; real restore health 200. Note: marker-absent-data-dir leg dropped in rerun (marker is the word `ok`); replaced by inbound-rows-0 + content checks. |
| Guardrails streaming enforcement (text + tool + thinking) | Go `internal/guardrails/{outbound,sse_frame,engine}.go` @`82f140b` (clone verified at pin; mask-restore #2189, reversible privacy placeholders, response-schema guardrail NOT ported) | **done — Pax gate PASS, device PASS 2026-12-24 at `3d1ddce`** | Jayden accepted merged+Pax criteria + tool/thinking inclusion 2026-12-24: all lanes chat/messages/responses/`/responses`/playground streaming text + tool-call argument deltas + thinking/reasoning deltas scanned per channel (choice/tool index keyed), bounded hold-back 512 chars under mask/block (Go `scanWindowChars`; single matches >512 chars outside the bound, stated), split-secret across chunks never emitted (split-at-every-boundary + 240-case deterministic fuzz invariants); warn/log_only zero hold-back, frames byte-identical, audit deduped per stream+detector+channel (divergence: Go warn row carries repeated-window findings); mask cross-frame, replacement whole in the frame the match starts in, held remainder stripped, only touched frames re-encoded (clean frames raw bytes, envelope prefix preserved), mask judged at release over tail+held lookahead so release-boundary-crossing matches redact once (Go released-window scan leaks that tail — safer divergence); block held frames dropped, pre-commit (nothing settled) plain 502 `Response blocked by a configured guardrail policy.` all lanes (Go `http.Error` shape), post-commit settled prefix + lane terminal (OpenAI stop+`[DONE]`, Anthropic `message_stop`, Responses `response.failed`/`guardrail_blocked`, Go terminal constants byte-exact); tool block never emits partial args reconstructing the secret, thinking same; resolution global->model->apikey replace-not-merge, provider/chain `stored_not_resolved`; default off, disabled/allow/log_only zero hold-back byte-identical; fail-open oversize/store/frame-parse named audit, upstream error frames unscanned; activity `guardrail_blocked` error row verdict status 451 retaining usage/cost (pre-commit wire 502, post-commit wire 200 SSE terminal); matched text never audit/log/activity/data-dir (audit reason names channel kind only); UI/doctor/scopeNote state streaming enforcing incl. tool/thinking. Architecture: upstream replies buffer whole in this router, so the transform runs frame-by-frame over the normalized chat-shape SSE in `forward_chat` after every combo/fusion attempt (non-retryable, legs not scanned individually, judge/main reply once; forced-stream/responses-wire normalize first, JSON reply to a stream request scans as buffered outbound) and simulates the wire commit point by hold-back release; masked chat SSE renders through Anthropic/Responses encoders so done/full-text frames inherit masked deltas; extractor also covers Anthropic `text`/`thinking`/`partial_json` and Responses delta + done/full-text shapes directly. **Go recording EXECUTED** (Go 1.27.5 workspace toolchain, harness `NewOutboundFor` Write/Close + audit capture vs pin): 14 cases — 6 byte-exact (mask text split, block pre-commit body, block post-commit terminals x3, clean byte-identical), 3 content-exact touched-frame key-order diffs (Anthropic thinking/partial_json, Responses delta), 1 audit-dedupe divergence, 4 safer divergences (Go leaks chat tool-args, chat reasoning, Responses done text, crossing-release mask; Rust redacts all) — replayed in `go_recording_stream_cases`, harness removed, clone clean. Evidence: cargo 299 (42+25+180+52), fmt clean, clippy workspace all-targets -D warnings clean; split-boundary unit+fuzz (every split point mask/block, 240-case LCG fuzz); fresh isolated serve smoke real model ok-pattern stream: disabled 200 ok logs 0, block 502 exact plain chat/messages/responses (thinking channel fired), warn/log_only/allow 200 ok, mask 200 [MARKER] ok-absent all 3 lanes, audit deduped per detector+channel, inbound 0, activity 3 guardrail_blocked error rows statusCode 502 (usage unreported on streams, retained when reported), doctor streaming line. Branch `snap/guardrails-streaming`, Pax gate PASS, merged main `a89503e`. **Device 2026-12-24 at `a89503e`: block 502 exact x3 (thinking audit x3), warn/log/allow/mask messages+responses PASS; two probe artifacts (activity detail shape is `detail.response`, probe read `response`; warn extracted-ok false from split deltas interleaved with metadata strings in probe concatenation, audit warn text+thinking proves judged) and one real leak: mask chat left OpenRouter `reasoning_details[].text` duplicate of the reasoning delta readable while `reasoning` was `[MARKER]` — extractor never judged it. Fix branch `snap/guardrails-streaming-fix` `839be53` (Pax gate PASS, merged main `3d1ddce`, cargo 300): reasoning_details text/summary extracted per-entry thinking-details channel, split-duplicate unit test. **Corrected device rerun PASS 2026-12-24 at `3d1ddce`** (per-field extraction, activity `detail.detail.response`): fresh guardrails off, disabled stream chat 200 ok per-field outbound logs 0; block stream chat/messages/responses 502 exact plain body x3, audit block thinking x3 deduped, activity guardrail_blocked 502 True error rows 3; warn 200 ok per-field audit warn thinking2/text1; mask 200 [MARKER] ok-absent per-field x3 lanes, chat raw-ok-count 0 (reasoning_details leak closed), audit mask text3/thinking6; log_only/allow 200 ok, allow logs unchanged; inbound audit rows 0; real restore health 200.** |
| Operator HTTP hooks P1 + antislop drop | Go `internal/guardrails/hooks.go` + `internal/db/settings.go` HookConfig @`82f140b`; no plugin system exists in Go/JS to port (bundled tokensaver toggles only; external-code plugins = invention, out of scope per Jayden 2026-12-24) | **done (device PASS 2026-12-24 at `5fcffb9`)** | Jayden accepted 2026-12-24: `preCallHooks`/`postCallHooks` execution (previously validated+stored, never run — silent no-op gap closed), envelope `{stage,request_id,api_key_id,model,body}` Go field order; pre per combo/fusion attempt (incl. same-model retry + panel legs + judge) after tokensavers + inbound guardrails, last before dial, 4xx verdict status/body/content-type relayed verbatim terminal (no failover/park; fusion leg verdict terminal for turn, legs recorded), 2xx empty observe, 2xx JSON object mutation chained in settings order, non-object ignored, mutation NOT re-scanned (documented trust); post on buffered normalized reply after outbound guardrails/streaming transform, before dialect render, observe/rewrite JSON, blocking failure withholds (503), streaming SSE body is non-JSON so post stage skips (Go envelope parity, stated), upstream error replies unscanned; fail-open default, blocking infra failure 503 `hook_error` naming stage+index never URL; timeout default 5s cap 30s, response truncated 10MiB (Go LimitReader parity), manual redirects max 5 (301/302/303 -> GET, 307/308 keep POST). SSRF/DNS-rebinding (Pax criteria): every hop resolves hostname, validates EVERY resolved address, pins dial to a validated address via client resolve override (checked address = dialed address, Host/SNI keep hostname); loopback allowed (Termux operator service; divergence from Go safe transport), metadata/link-local/unspecified/multicast + metadata hostnames always blocked, private/CGNAT/ULA blocked unless `ALLOW_PRIVATE_NETWORKING=1` (Go env parity), redirect hops revalidated+repinned (redirect-to-metadata blocked, unit-proven), URL userinfo + non-http(s) schemes refused; plain client (wreq no emulation/no proxy/http1, TLS verify on, only content-type sent — Zen Bun identity never reused; no new dep). Audit tracing rows stage/index/outcome/status/latency only, never URL/headers/body; activity error rows finish_reason `hook_rejected`/`hook_error` with usage/cost retained post-side; doctor `hooks: pre N post M` counts only; Security panel honesty text (settings-JSON only, no editor, Go parity; order stated); defaults no hooks = zero-latency pass-through. Antislop dropped: dead config-only toggle (no engine/UI in any source) removed from PluginsConfig/known-plugins (legacy import + heal drop it like serena, logged), doctor/settings view/write/persist never echo or store it (writes tolerated silently, existing flat keys drop on next save). **Go recording EXECUTED** (Go 1.27.5 harness over pin HookStage + httptest, removed after, clone clean): 8 cases — observe-empty, mutate-chain (envelope 2 body carries step1), non-object-ignored, pre-verdict 403 verbatim, post-403 fail-open, pre-500 fail-open, post-500-blocking 503 exact envelope, post-rewrite — all match Rust decision table (replayed in `stage_decision_table_and_fuzz` + 240-case LCG fuzz invariants: returned body always JSON object, verdict only pre 4xx, 503 only blocking, token never in rejection body; SSRF classification + redirect-to-metadata unit-proven). Fresh isolated serve smoke (local Python hook server, URL token query): defaults chat 200 ok; pre+post observe stages/envelope keys exact (pre per attempt); pre mutate banana->ok prompt reply `ok`; pre verdict 403 exact body; pre 500 fail-open downstream + blocking 503 exact `hook_error` token absent; post rewrite content `REWRITTEN`; post blocking 500 -> 503 withheld token absent; SSRF metadata + private blocking 503 pre-dial, token/IP absent from response; antislop PUT then settings GET antislop absent; doctor `plugins: all off` + hooks line; token absent serve log + data dir after hooks cleared (config stores the configured URL 0600 while set, operator config at rest). Upstream free-lane flakiness during smoke (big-pickle stealth 400, hy4 unavailable retries) — legs retried to 2xx, hook behavior unaffected. Pax gate PASS (`snap/http-hooks` `4dce3c7`), merged `5fcffb9`. Device PASS 2026-12-24 at `5fcffb9` (Termux attested android artifact auto-selected by headSha, isolated data dir port 17070, local Python hook server 127.0.0.1:18099, URL token generated in-script never echoed): legacy import dropped antislop + serena (logged `unknown legacy plugin(s) dropped on import: antislop, serena`), doctor `hooks: none configured` + `plugins: all off`, doctor plugins-line antislop count 0; health 200, settings defaults hooks empty + antislop absent, no-hooks chat 200 ok; observe pre+post chat 200 ok envelope stages `[pre_call, post_call]`; pre mutate banana->ok chat 200 ok; verdict chat 403 exact body; fail-open 500 chat 200 ok; blocking 500 chat 503 exact `hook_error` body token absent; post rewrite chat 200 content `REWRITTEN`; SSRF metadata blocking chat 503 exact `metadata address blocked` body token/IP absent; antislop PUT 200 then settings antislop absent; hooks cleared; token count 0 in data dir files, doctor output, and hook events; real install restored port 20128 health 200. |
| Guardrails provider resolution + chain drop | Go `internal/guardrails/resolver.go` @`82f140b` (scope chain global->provider->model->apikey; provider dead in Go — no production call site populates `Target.Provider`, inbound apikey-only, outbound apikey+model; chain scope type exists but resolver excludes it) | **done (device PASS 2026-12-24 at `390e367`)** | Jayden accepted Snap rec + Pax criteria 2026-12-24: provider policies resolve outbound non-stream + streaming by ACTUAL final provider (`reply.source` of the winning attempt — combo retry winner, fusion judge/main reply; legs not scanned individually), identity naming = activity `upstream` (`zen`/`kilo`/`llm7`/`ovh`/`local`/custom source id); precedence global->provider->model->apikey replace-not-merge (winning row's detectors only, fixtures all scope combos + disabled-provider skip + inbound-style target); inbound stays global+apikey stated UI/scopeNote/doctor/docs (provider unknown pre-routing); chain dropped — UI scope option removed (stored rows list under All scopes), create/move-into-chain/rename-scope-id named 400 `chain scope is dropped: ...`, stored chain rows tolerated list/edit-in-place (toggle/name/config same scope+id)/delete, `effectiveAction: stored_not_resolved`, never resolved (chain-only resolver fixture None); no policy-import surface exists (settings import carries no policies; stored rows only via local guardrails.sqlite3). Provider `effectiveAction: outbound:<action>` honest (never inbound); outbound/streaming audit rows record provider column + `reason: resolved scope <scope> (<id>)` (streaming prefixed `streaming <kind> channel; ...`), inbound audit shape unchanged, matched text never logged; stored provider warn/mask/block enforce outbound once `guardrailsEnabled` on (CHANGELOG + doctor flag); defaults/no-provider-policy byte-identical. Evidence: cargo 306 (42+25+187+52; +2 provider/chain tests), fmt clean, clippy workspace all-targets `-D warnings` clean; fresh isolated serve smoke ok-pattern (custom `(?i)\\bok\\b`): actual provider discovered via warn-policy audit = `kilo` in sandbox (big-pickle zen attempt fails over, winning attempt kilo — failover-winner identity proven live), disabled 200 ok logs 0, matching provider block 451 exact + audit `provider=kilo reason=resolved scope provider (kilo)`, stream 502 exact plain + `streaming thinking channel; resolved scope provider (kilo)`, retarget to zen (non-matching) 200 ok, model warn overrides provider block 200 audit resolved model, inbound literal-ok prompt 200 inbound audit 0, chain create/move-into 400 named, stored chain sqlite-seeded list `stored_not_resolved`/toggle-in-place 200/delete 200/list empty, apikey log_only overrides model+provider 200 audit resolved apikey, doctor provider-outbound + chain-dropped line. Web check not run locally (no node_modules; CI builds bundle). Limits: fusion-judge identity proven by code path (`send_once` sets `source: model.source` per attempt, failover advances `current`, fusion returns judge dispatch reply) + resolver/scan fixtures + live zen smoke — no local mock upstream exists to force a failover winner in smoke. Branch `snap/provider-chain-resolution` `91b4e78`, Pax gate PASS, merged main `390e367`. **Device PASS 2026-12-24 at `390e367`** (Termux, attested artifact, isolated data dir, ok-pattern): fresh guardrails off; global warn chat 200 ok, audit discovered actual provider `zen` reason `resolved scope global`; provider=zen block `effectiveAction: outbound:block`, chat 451 exact, audit provider zen reason `resolved scope provider (zen)`, stream 502 exact plain body; retarget nonexistent provider chat 200 ok; model warn overrides provider block chat 200, audit provider zen reason `resolved scope model (big-pickle)`; chain create 400 named; inbound audit rows 0; cleanup policies deleted + guardrails disabled; real restore health 200. |
| Per-key governance G1+G2 | 9router-go `internal/db/{apikeys,dashboard_apikey,plans,modelaccess,budget_spend,quota_reset}.go` @`82f140b` (periods daily/weekly/monthly/total from `IsValidPlanPeriod`) + vendored `web/` policy-modal contract (`ApiKeyPolicyModal`, `ApiKeyBudget`); decolua/9router @`44e0aa4` has no client-key governance surface | **done (device PASS 2026-12-24)** | Additive `keys.sqlite3` columns (allowlist JSON, RPM, concurrency, tokenQuota, limitMicros, limitTokens, budgetPeriod, alertPct, hardCutoff default 1, metadata, quota-reset marker/id), unlimited defaults, rollback binary ignores them (named-column selects). Write surface: create + policy update (omitted = keep) accept `expiresAt`, `allowedModels`/`models`/`access{restricted,allow}` (one spelling), `rateLimitRpm`, `rateLimitConcurrency`, `tokenQuota`, `limitMicros` XOR `budgetUsd`, `limitTokens`, `budgetPeriod`, `alertPct` 0-100, `hardCutoff`, `metadata` (JSON-object string); strict validation (negative/typo never stores 0=unlimited). Remaining plans/templates, TPM/RPH/RPD, contextLimit, queueTimeoutMs, per-session caps, temp raise: nonzero = named 501, modal honesty banner + create-modal context note. Structure (Jayden code-quality order): new `crates/router-server/src/governance.rs` owns domain types/windows/rate counters/gate (`check_spend`/`check_rate` split, micros<->USD helpers single-sourced, civil-date helpers reused from `activity`, no manual URLs in touched code, zero >100-col lines in `governance.rs`/`keys.rs`); `keys` = storage/auth/write parsing, `lib` = wiring + lane-envelope rendering only (pre-existing >100-col lines in `lib.rs`/`activity.rs` untouched, monster-file refactor is a separate unit). Enforcement pre-dial in `forward_chat` (all lanes; playground/no-key identity None untouched): allowlist exact + combo spelling either way, denied 403 `model_not_allowed` naming the model, `/v1/models` filtered; tokenQuota = activity input+output since reset marker, period budget = cost micros + tokens since max(UTC window start, reset), main row only (new activity `leg` marker, SQLite meta + JSONL; historical legs unmarked count as main, stated), cached/reasoning subsets never re-added, free/unpriced cost 0 (cost axis never trips on free lanes, modal + budget `note` state it); exhausted = 429 `quota_exceeded` (no Retry-After) / `budget_exceeded` (Retry-After to window end) when hardCutoff, warn+allow when off; concurrency slot held whole buffered forward via Drop permit (panic-safe), RPM fixed UTC-minute window consumed only after allowlist/quota/concurrency pass, both atomic under one mutex (16-thread race fixture: exactly cap wins), in-memory (restart resets windows, stated); denials render lane envelopes with governance code (never `client_error`, which remaps 403 to provider 503), no activity row, upstream never dialed. Expired = identical 401 `Invalid API key.` as unknown (no oracle; divergence from Go distinct message, Jayden criteria); corrupt allowlist JSON fails closed 503 for that key; poisoned limiter/activity lock fails closed only for governed keys. Reads: list computed usedTokens/spentMicros/spentTokens/remaining*/budgetResetAt, `GET|PUT /api/keys/{id}/models` real (PUT handler split from GET), `GET /api/keys/{id}/budget` Go `ApiKeyBudget` shape (armed/spent/remaining/resetAt/status ok/approaching/exhausted), reset-quota stamps (activity head id, precise ms) marker + `quotaResetId` — device race root was marker re-derived from second-precision RFC3339 so same-second pre-reset rows still counted; usage now counts rows after the marker id (timestamp fallback for id reuse after clear / pre-fix markers), same-ms + second-reset regression fixture. Doctor governance counts (governed/expired/expiring<=7d). Ungoverned defaults byte-identical, zero counters. Evidence: cargo 313 (42+25+193+52; +6 governance/activity fixtures incl. same-ms reset marker: create/update/models/budget/reset, period windows, 16-thread RPM/concurrency race, gate denials+permit, usage main-row-only), `cargo fmt --check` clean, `cargo clippy --all-targets --locked -- -D warnings` clean (pedantic via workspace lints; two justified cast allows inside the micros helpers only). Fresh isolated serve smoke 24/24: health, empty keys, expired 401 byte-identical to unknown, allowlist 403 named + `/v1/models` filtered (ungoverned 25), RPM=2 third 429 `rate_limit_exceeded` Retry-After in 1..60, tokenQuota=1 second 429 `quota_exceeded` no Retry-After (244/1), reset-quota id 1 then chat 200, daily limitTokens=1 second 429 `budget_exceeded` Retry-After to window end, budget read exhausted/armed/spent>limit/remaining 0/resetAt, budgetUsd=1e-6 free-lane chats 200x2 (cost axis $0, stated), TPM/contextLimit nonzero 501 named, plans 501, models PUT/GET round-trip then chat 200, list computed usage + masked secrets, ungoverned chat 200, doctor `governance: 6 governed, 1 expired, 0 expiring<=7d`, secrets absent from data dir + server log. Live concurrency smoke: 4s pre-hook holds slot, parallel second 429 `concurrency_exceeded` Retry-After 1, first 200, post-release 200. Cost-axis exhaustion proven in gate fixture (seeded $0.25 activity vs 250000-micros ceiling), not live (free lanes price $0). Web bundle not built locally (no node_modules; CI builds it). **Device PASS 2026-12-24 (Jayden, Termux, isolated data dir port 17070, attested artifact)**: at `afdf6eb` fresh health 200, six keys created, expired 401 byte-identical to unknown 401, allowlist 403 `model_not_allowed` + `/v1/models` filtered (0 vs ungoverned 26 with big-pickle), RPM=2 chats 200/200 ok then third 429 `rate_limit_exceeded` Retry-After present, tokenQuota=1 first 200 ok second 429 `quota_exceeded` Retry-After absent, reset-quota 200 but immediate chat 429 (sole FAIL: same-second marker race above), daily limitTokens=1 second 429 `budget_exceeded` Retry-After present, ungoverned 200 ok, secret occurrences 0 in isolated data dir, doctor `keys: 6 stored, 6 active; governance: 5 governed, 1 expired, 0 expiring<=7d`, real health 200. Fix merged direct to main `2c6e601` (Pax gate PASS); re-probe PASS: fresh health 200, quota=1 first chat 200 ok, cycle 1 and cycle 2 each over-quota 429 `quota_exceeded` -> reset-quota 200 -> immediate chat 200 ok, secret occurrences 0, doctor `keys: 1 stored, 1 active; governance: 1 governed, 0 expired, 0 expiring<=7d`, real install health 200 on 20128. Limits stand: cost-axis exhaustion fixture-proven only (free lanes $0), rate windows in-memory (restart resets), weekly anchor divergence risk vs Go, historical fusion legs unmarked, web bundle CI-built. |
| U1 bansos decoupling + .env + default login | Jayden direction 2026-12-24 (own config/.env; default password as 9router-go `123456`) | **done (device PASS 2026-12-24)** | Legacy `~/.bansos/config.json` import/heal/marker/backup deleted; existing `config.json` loads unchanged, unknown plugins drop, toggles default off, stored default port 20128. `<data_dir>/.env` generated 0600 on first serve/start (generated base64 master unless sealed slots already exist, then blank+warning), known keys only, process env wins, never overwritten. Fresh install seeds login on + Argon2(123456) `password_changed=0`, `defaultPassword` in status/settings/UI, LAN bind refused until changed; existing decided/undecided untouched; CLI reset still clears to off. Evidence: cargo 316 (44+26+194+52), fmt/clippy clean, fresh+existing+sealed serve smoke 29/29. Device PASS 2026-12-24 at `8a4bbdf`: isolated fresh dir (HOME bansos config present) bansos log lines 0, backup/marker absent, `.env` 600 + master, hash unchanged on restart, settings no-session 401, status requireLogin/defaultPassword true, wrong 401, `123456` 200+cookie, change old 401/new 200/defaultPassword false, master+password log count 0, doctor auth/env; real before-probe invalid (stale/not running), after health 200 requireLogin false/hasPassword false (existing off unchanged), real `.env` created 600. Duplicate identical commit `437b45c` under `8a4bbdf` from push-timeout retry; tree correct. |
| U2 provider-direct model sync | Jayden direction 2026-12-24 (replace written defaults with latest provider models; free lanes free-only; sync provider-specific directly, not models.dev) | **done (device PASS 2026-12-24)** | Only lanes present sync: Zen (`opencode`) + Kilo (`kilocode`); no LLM7/OVH lane exists (dead source references + vendored web LLM7 registry rows removed; historical ledger mentions remain), local/custom generic listing parser only, no invented lane. Each enabled lane fetches its own `/models` via `endpoint(base_url, "models")` (Zen Bun fingerprint + identity headers; Kilo catalog headers with configured key, never logged), free-filter from listing metadata (Zen zero `cost.text` prices else `-free`; Kilo `isFree`/zero pricing/`:free`, extras recorded paid gating), synced list replaces written defaults wholesale for `/v1/models`/dashboard/routing/allowlist; models.dev pricing/caps overlay only. Auto default ON 6h (global + per-lane toggles, interval 15..1440 validated), startup/periodic background, single-flight per lane, timeout/backoff 15m doubling capped; cache `provider-models.json` atomic 0600, failure keeps last good `stale` + named error, pre-first-sync written free-only fallback labeled `static` (Zen seeds, Kilo empty), disabled never synced/listed (manual skip counted), manual per-provider/all sync existing endpoints, doctor/catalogState/Models UI source/stale/age/error/toggles/sync-now. Evidence: cargo 328 (44+33+199+52, +12), fmt/clippy clean; fresh smoke `ROUTER_CATALOG_SYNC=off`: auto-sync Zen 9/Kilo 15 exactly direct-listing free counts+ids (145->9, 480->15), no paid ids, cache 0600, toggle/validation/manual/disabled/re-enable/chat/paid-unknown/doctor legs PASS. Web bundle CI-built. Device PASS 2026-12-24 at `be5a59e`: poll 0 zen synced 9 / kilo synced 15, total 24, `/v1/models` 24, free rule True, paid 400 unknown, toggle off persisted + manual sync 2, kilo disabled unlisted/manual 404, re-enable 15, chat 200, cache 600, doctor auto on 360m opencode 9/kilocode 15, real health 200 doctor synced 9/15. **Dead-strip follow-up (Jayden 2026-12-25):** on load + every successful sync, dead disabled/alias/deprecation entries stripped, combo members replaced first-supported same-lane (enabled preferred, dedupe/order, prefix preserved; empty only when nothing supported), key allowlists pruned (all-dead replaced, never empty=all); lane judges only post-successful-sync, bare ids only when both lanes synced; UI unavailable section/badge removed. Endpoint home card compact single-line header + 32px Local/Tunnel/Tailscale rows. |
| U3 UI density + smoothness | Jayden direction 2026-12-24 (spacing inconsistent/too big, heavy UI not smooth) | **done — device PASS 2026-12-25** | Density tokens in `web/src/index.css` (spacing 4/8/12/16/20/24, page16/card14/modal16/gap12/control32/cell8x10/sidebar-item32, radius8/10, type12/13/14/16/20) + shared utilities page-shell/card-pad/modal-pad/section-gap/control-h/long-list; shell page pad 40->16, sidebar 288->240, topbar 64->48; global normalization across 101 web files. Metrics before->after: distinct spacing steps 19->15, max p- 48->20px avg 12.5->10.9, transition-all 66->0, backdrop-blur 35->0, heavy/custom shadows 71->0, rounded-2xl/3xl 53->0, duration>=200 22->0, gap>=20 17->0; index.css 27967->30084B (tokens/utilities). Motion transform/opacity/colour 150ms, opaque sidebar/topbar, soft shadow only, prefers-reduced-motion, content-visibility long model list, fixed control/table rhythm. No JS/API change. Evidence: bun frozen install + vp build PASS 12s, dist CSS grep page-shell/long-list/reduced-motion present blur/transition-all 0; svelte-check pre-existing TS7 contentMappers config failure; backend untouched, cargo not run. Device visual: Jayden flagged home/endpoint/tunnel/tailscale title->content + navbar spacing; follow-up normalized all 152 components (title12/subtitle2/content12, label mt12/mb4, nav item32/px10/icon16/gap2, outliers >=16px space-y/gap/mb/mt/pt/py -> 0 except LoginView hero + modal-overlay p-4). Iterations after device visual: dead models removed from every option source (picker/provider synced-only 9/15, then auto-prune/replace on load + successful sync — disabled/alias/deprecation stripped, combo dead replaced first-supported same-lane, allowlist all-dead replaced never emptied, unavailable UI deleted); endpoint Local/Tunnel/Tailscale compact single-line header + 32px rows (title baseline->first content ~46->~24px); navbar section label prev->label 16->8px label->item 6->4px; search inputs pl-9 (icon overlap fixed); provider select-all active-only ("3 active of 9", disabled excluded from count/sweep); Token Saver Apply Recommended derives from one RECOMMENDED_PLUGINS list so ADHD listed == applied at full (Ponytail/Headroom stay off). Evidence: cargo 332 passed, clippy --workspace --all-targets -D warnings clean, fmt clean, picker/modelListFilter/recommendedPreset tests pass, vp build PASS, Pax gate PASS. **Device PASS 2026-12-25 (SGT) at `32db0e1`** — Jayden: overall good, then "Worked" after select-all + ADHD fixes. |
| A1 activity slice | Go `usageHistory/usageDaily/requestDetails` @`82f140b` | **partial** | No-silent-loss first: corrupt persisted lines counted (`corrupt_lines()`), append failures logged (were swallowed). Full A1 design: Go-shaped records, backfill marker+reconcile counts/sums (backfilled = source lines - quarantined, token sums equal), quarantine unparseable lines counted never dropped, append-failure loss accepted-and-logged (not queued; activity is observability, chat must not block) — stated explicitly. **Cutover named**: dual-write JSONL+Go-shaped store for one device-verified release, reconciliation report in doctor (counts/sums/corrupt), then read-switch, then JSONL writer removed in named follow-up after one more device PASS; exit condition = reconciled counts/sums + device PASS on reads. Store engine after rusqlite spike (link-only proof, +1.84MiB, PATH shim build-time, device runtime gate owed at C2). Reads already Go-shaped; O(history) scan per usage poll is the perf debt. |
| TR3 Responses stream slice | Go `responses_stream.go`/`responses_state.go` @`82f140b` | **partial** | `sequence_number` on every encoder event from 1; `finish_reason:length/content_filter` -> `response.incomplete` + status incomplete + `incomplete_details.reason` (max_output_tokens/content_filter). Usage details done: terminal `usage` is Go `toResponsesUsage` + `cacheWriteSource`/`cacheCreationInPrompt`/`normalizeResponsesContextUsage` — cached (flat > prompt-details, input-details cached unread), reasoning (`completion_tokens_details`), cache-write resolution across flat/named-nested/alias shapes with precedence, inclusion marker only beside a nonzero write, excluded write folded into input/total once, 5m/1h split, exact Go `encoding/json/v2` field order incl. zero `prompt_tokens`/`completion_tokens`/`cached_tokens`/`cache_read_input_tokens`. Counts up front: recorded **48** hand + **300** generator (seed 7) cases from real Go `toResponsesUsage` via same-package wrapper in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr3usage`, local only), diff **348/348 exact**, gate behavior pass (package-wide recording/coverage/panics checks fail on the other bridged translator exports, out of slice scope); generator caught the marker-without-write case, fixed. decolua/9router @`44e0aa4` sparse ref has no `open-sse/` usage shape — Go wins. Provider wire untouched (client-facing terminal event only); non-stream `render_response` usage twin not yet aligned. Custom-tool events done with TR2 CustomToolNames threading (see TR2 row). Lazy created done: usage-only/empty-choices chunks emit nothing (usage still captured), first choice chunk opens `response.created` (background:false/error:null/output:[], no model/usage) + minimal `response.in_progress`, response id `resp_<chunk id>`, stable created_at from encoder init, empty-stream flush terminal-only, handler eager start removed. Counts up front: Go `Responses` test suite **161** tests pass @82f140b (throwaway copy `~/workspace/scratch-9router-tr3lazy`, local only) + Rust lazy fixture. **Device PASS 2026-12-23 at `f4c942d`**: CI run `51231129496`, artifact sha256 `5d4ffd42…`, attestation verified, health ok, combo/fast 200, `/v1/responses` completed with usage. Reasoning precedence/think-split done: one source wins (reasoning_content>reason_result>reasoning>reasoning_details>thinking parts), first think block split with cross-chunk carry, single-shot reasoning item; counts up front: 21 hand cases source-traced from Go @82f140b (no Go recording this slice — go unavailable/blocked in env), Rust fixture. Markdown hold-back + split id/name + invalid-args done: Go `holdMarkdownBoundary` ported (fence-info final-line run capped 32 bytes, 1-2 backticks / 1-3 asterisks in opener context, closing fence emitted, hold flushed on close incl. hold-only answers); tool items announce only once id+name both known (fragments buffer per index, pre-announcement argument bytes ride the done item with no delta, id-never closes nothing, custom split never announces as function); non-custom arguments that do not parse close `response.incomplete`/`tool_call_arguments_incomplete` (finish-reason incomplete applied first, custom freeform exempt, empty args `{}`); empty/dropped-only streams emit no empty message item. Counts up front: recorded **138** unique cases (38 hand + 100 generator seed 7) from real Go `TranslateOpenAIToResponses` via projection wrapper in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr3md`, local only; minted-id prefix kept, output_index/sequence/status/model/usage projected out, terminal output tool-items only), diff exact as part of **261/261** with the TR2 shape slice below, gate behavior pass (package-wide ported/size/error-case checks fail on the other bridged translator exports, out of slice scope), generator fuzz seed 42 **178/178** fresh. Overlap accounting (Pax): this corpus is disjoint from the earlier 233/248/238/348 corpora by construction (different wrappers, projections and inputs, not re-runs); hand+generator inputs deduped internally (265 -> 261 unique across both slices), branches covered are fence/inline/asterisk/closer/cap/hold-only, id-first/name-first/both/id-never/custom split, and invalid-args finish precedence. **Device PASS 2026-12-23 at `4799b51`**: CI run `51240847578` (headSha verified before download), artifact sha256 `87450708…`, attestation verified, health ok, shape error `responses input must be a string or array` HTTP 400, `/v1/responses` stream fenced-code pong (created/in_progress/output_item.added/content_part.added/output_text.delta), combo/fast 200 big-pickle. Parity fix (Jayden decision verbatim: "Parity: revert reuse, keep fail-closed"): sequential `output_index` reverted to Go/JS reuse — message/reasoning carry the choice index, tools the tool-call index, both commonly 0, text after a tool call reuses the closed message item (no fresh item/second done); terminal `response.output` keeping both items is beyond parity-reuse, classified (Pax review): Go index-keyed overwrite is a Go bug (message/tool collision drops an item), decolua terminal behaviour keeps both, Rust keeping both is a deliberate improvement, **accepted by Jayden 2026-12-24** (small-decisions bundle, fixture `responses_output_index_reuse_keeps_terminal_items`) — same treatment as shape-reject. decolua verified against an actual clone @`44e0aa4ffabc` (open-sse checked out, replacing Pax's fork evidence; no difference vs fork findings): `open-sse/translator/response/openai-responses.js:73` `idx = choice.index || 0`, `:357/:376` tool `output_index: tcIdx`. Counts up front: recorded **273/273 exact** (146 stream + 127 shape; 46 hand + 30 hand-shape + 200 generator seed 1234, deduped 276->273 unique; generator `gen_inputs.py` sha256 `42e7bed1…`, Python 3.12.3, fresh-seed rotation from seed 7/42) from real Go @`82f140b` via projection wrapper incl. `output_index` (evidence `~/workspace/scratch-9router-parity`, local only; 273/273 excludes terminal projection — terminal output tool-items only in the recording, both-items divergence covered by the cargo fixture, excluded not hidden), gate behavior pass 273/273 recorded + cargo counts in gate report (package-wide ported/size/error-case caveats as prior slices), fuzz seed 9876 **179/179** fresh; cargo **159 tests** (8+22+84+45). Hand branches: message+tool both 0, reasoning+message+tool all 0, tc 1/2, choice index 2, text-after-tool, two tools, custom tc0. Nameless-with-id stream calls still drop instead of Go's done-without-added `name:""` item. Provider wire untouched. Non-stream `render_response` usage twin done with TR4/TR5 remainder slice: usage is the shared stream `toResponsesUsage` shape (details/cache-write fold/zero members, upstream total ignored), finish length/content_filter renders `incomplete` + `incomplete_details.reason`, empty text with no tools renders empty output; recorded in the 227/227 corpus above. Remaining TR3: none named. |
| TR2 Responses lowering slice | Go `internal/translator/responses_request*.go` @`82f140b` | **partial** | Chat-safe envelope passthrough (temperature/top_p/parallel_tool_calls/text/service_tier/max_completion_tokens; store/previous_response_id/metadata stripped so they cannot leak into Zen gate — explicit divergence from Go spread), tool_choice preserved + hosted pin relaxes auto, allowed_tools fail-closed filter + mode map, custom->function `{input}`, namespace unpack, strict preserved, params normalized, nameless dropped, blank input `...`, reasoning effort any string, summary precedence, tool output/id verbatim, `functions.` strip, custom call input wrap, assistant reasoning_content only when present. Counts up front: recorded **3** cases real Go `ResponsesToChatRequest` throwaway copy (evidence scratch-9router-tr45). Missing-role exact rule done: Go `rejectResponsesMissingRole`/`responsesItemLacksRole` ported — typed message or typeless-with-content item with missing/null/empty role rejected pre-conversion as `missing message role: Missing required parameter: 'input[i].role'` (400 via existing handler mapping; empty role previously forwarded, typeless no-content item previously refused — now skipped like Go `consumeItems`). Counts up front: recorded **18** cases real Go `ResponsesToChatRequest` throwaway copy + **150**-combo diff/fuzz (type×role×content×position; evidence `~/workspace/scratch-9router-tr2mr`, local only): 42 missing-role rejects exact index, 78 converted exact, 30 Go passthrough shape-errors (non-string role/type, non-object item: normalize fails, body unconverted) diverge by design — 16 convert ignoring the bogus role on tool/reasoning/typeless-empty items, 14 reject locally, never forwarded unconverted. decolua JS `openai-responses.js` @`44e0aa4` has no such rejection (forwards undefined role, skips typeless) — Go's LiteLLM rule wins, documented divergence. Provider wire untouched. additional_tools + encrypted_content done: input `additional_tools` declarations merge after body tools (converted together, allowed_tools can pin them), reasoning `encrypted_content` (last non-empty wins) attaches to the following assistant message/call as `encrypted_content` even with no visible text, non-assistant turn discards the reasoning buffer, reasoning between calls of one turn stays buffered. Counts up front: recorded **33** hand + **200** generator (seed 7) cases from real Go `ResponsesToChatRequest` via slice-projection wrapper in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr2at`, local only), diff **233/233 exact**, gate behavior pass (package-wide ported/size/error-case checks fail on the other bridged translator exports, out of slice scope), generator fuzz seed 42 **200/200** (caught reasoning-between-calls claim, fixed). Recording also caught two pre-existing divergences, fixed in-slice: flat function tools were dropped (`is_obj` counts undefined, so flat looked chat-shaped) and `functions.` prefix was not stripped from flat/custom tool names (allowed_tools now compares stripped names like Go); assistant message + following call no longer merge into one turn (Go `flushAssistant`). decolua @`44e0aa4` sparse ref has no `open-sse/` — Go wins. Zen chat wire strips `encrypted_content` (gate byte-stable, bansos responses-item strip spirit); Kilo carries it (Go parity). Content-part verbatim done: Go `convertResponsesContent` ported — string passthrough, `input_text`/`output_text` -> chat text parts (text verbatim, `null` when absent, extras dropped; all-text arrays no longer join into a string), `input_image` -> `image_url:{url:image_url|file_id|"",detail|auto}`, every other part (input_file/refusal/audio/chat-shaped/typeless, `null` part as `{}`) forwarded untouched to the chat wire, non-string/non-array content and arrays holding a non-object part forwarded as-is, missing content `null`. Counts up front: recorded **48** hand + **200** generator (seed 7) cases from real Go `ResponsesToChatRequest` via exact-chat-messages projection wrapper in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr2cp`, local only), diff **248/248 exact** (6/248 before), gate behavior pass (package-wide ported/size/recording/coverage checks fail on the other bridged translator exports, out of slice scope), generator fuzz seed 42 **200/200**. String-content wire unchanged; array content now carries Go part shape on both lanes (detail `auto` included). CustomToolNames threading done: Go collection ported — history marks first (`custom_tool_call`, or `functions.`-prefixed `function_call`; blank names skipped), then body declarations, then `additional_tools` (namespace unpack depth-first tools/functions/items; a `function`-carrying declaration never marks, even typed custom; `functions.` stripped, dedup first-seen, allowed_tools filter cannot unmark) — names ride the parsed turn as `customToolNames` only, never the provider body (byte-identical chat body pinned), and thread in the handler to the stream encoder on all lanes (Zen caller-tools bridging stays Zen-scoped; a bridged call whose final name is custom replays custom). Stream encoding (TR3 custom-tool events, consumed here): custom calls announce as `custom_tool_call` (`ctc_<call_id>`, `input:""`), buffer argument fragments with no delta, close with one `custom_tool_call_input.delta`+`.done` carrying `extractCustomToolInput` (unwrap `{"input":"..."}`, else verbatim; empty args -> `{}`), terminal output carries the custom item; bare/`functions.` spellings match both ways. Counts up front: recorded **38** hand + **200** generator (seed 7) cases from real Go `ResponsesToChatRequest` + `TranslateOpenAIToResponses`/`SetCustomToolNames` via projection wrapper in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr2ctn`, local only; minted-id prefix kept, output_index/sequence/status projected out), diff **238/238 exact**, gate behavior pass (package-wide ported/size/recording/coverage/error-case checks fail on the other bridged translator exports, out of slice scope), generator fuzz seed 42 **197/197** fresh (200 generated). Go non-stream `ChatResponseToResponses` receives no names, so `render_response` stays function-shaped (Go parity, twin gap noted). Provider wire unchanged. Fail-open shape errors done (pulled ahead of TR6/TR7 per Pax): Go `normalizeResponsesInput` typed-decode shapes — input neither string nor array (incl. null/object/scalar), non-object item, non-string `type`/`role`/`name`/`call_id`/`arguments`/`encrypted_content`, malformed `summary`/`tools` — reject locally (400, named field) instead of Go's body-untouched passthrough, never forwarded unconverted (missing-role divergence pattern); `null` decodes to Go's zero value (null item skipped, null typed fields absent), duplicate keys last-wins for the shape gate. Counts up front: recorded **123** unique cases (27 hand + 100 generator seed 7, 4 hand/generator duplicates removed) from real Go `ResponsesToChatRequest` via accept-boundary projection wrapper in the same throwaway copy (evidence `~/workspace/scratch-9router-tr3md`, local only; accepted = converted, Go passthrough/error and Rust reject both count not-accepted, roles/system pinned for accepted), diff exact as part of **261/261** with the TR3 slice above, gate behavior pass (same package-wide caveat), fuzz seed 42 **178/178** fresh across both slices. Overlap accounting (Pax): disjoint from the 233 additional_tools/encrypted, 248 content-part and 238 CustomToolNames corpora (different wrapper/projection/inputs, not re-runs of the same corpus); branches are typed-field/summary/tools/null/non-object/scalar-input shapes. Blank-name history calls drop per item (decolua `open-sse/translator/request/openai-responses.js:114` continue, #444 @`44e0aa4ffabc`; Go `consumeToolCall` same skip) — sibling calls/turns survive, no empty `tool_calls` assistant turn is flushed (Go/JS create the turn before the blank check; that quirk deliberately not copied, blank-only excluded from the exact corpus, cargo-tested; mixed blank branches in the 273/273 parity recording above). Shape-reject is Jayden's accepted fail-closed security divergence (decision verbatim: "Parity: revert reuse, keep fail-closed") vs Go/JS passthrough/coerce — decided, not merely documented. `encrypted_content` is carried verbatim only as continuity data (attached to the following assistant turn, stripped on the Zen wire, carried on Kilo) and is never logged: activity events carry no content/body fields and no logging path prints request bodies (checked `activity.rs` + server log sites, Pax item). Remaining TR2: none named for lowering. |
| TR4/TR5 Anthropic slice | Go `internal/translator/request.go`+`response_message.go` @`82f140b` | **partial** | Thinking->`reasoning_effort` (BudgetToLevel midpoints, disabled=none, adaptive/output_config effort xhigh/auto->high), billing-header strip per system block + `\n` join, max_tokens positive-int omit (no translator 400), stop_sequences string/filter, tool_choice string passthrough + unknown->auto, `disable_parallel_tool_use`->`parallel_tool_calls:false`, tool `strict` bool preserved, mid-conversation system->`<instructions>` user, empty user dropped; TR5 usage cache split (input 100-80=20, cache_read/creation), reasoning_content thinking block with text, array content join, `content_filter`->refusal, function_call->end_turn, id `chatcmpl-` strip bare, empty-name tool skip, truncated-args repair / `{"raw":…}`. Counts up front: recorded **4** cases from real Go `TranslateClaudeToOpenAI`/`TranslateOpenAIToClaude` in throwaway copy (evidence `~/workspace/scratch-9router-tr45`, local only), outputs match Rust fixtures. Argumentless drop done (converted lane): bare tool_use drops only when same tool elsewhere carries arguments, paired tool_result/web_search_tool_result drops, always-bare tools survive; counts up front: Go argumentless suite **5** tests pass @82f140b + Rust fixture. Tool-history repair done: missing-result `[No response received]` insert at contiguous block end, id minting call_<seq>_<k>/call_tool_<i>, id-less result pairing; counts up front: recorded 9 cases real Go TranslateClaudeToOpenAI + upstream 5/5 subtests. Three-way check for the argumentless drop (Pax): decolua/9router @`44e0aa4` sparse ref carries no `open-sse/` translator source, so no JS behavior could be checked at the pin — Go @`82f140b` wins by default, stated rather than assumed. Media + inline edits + sanitizeToolArgs done: image/document base64 parts in document order (empty media/data emit, document url/text drop), tool-result images lift behind `[Image from tool result <id>]` (empty media type defaults `image/png`), text-only collapse `\n`-join incl. empty parts, empty `text` member omitted in array parts, assistant media parts kept, empty tool content `null`, empty reasoning/tool description omitted, absent tool_choice omitted; inline `tool_addition`/`tool_removal` replay (replace in place, append first-addition order, duplicate last-wins, removal-then-addition appends, addition-then-removal quirk kept, nameless blocks count changed, edit-only turns drop, all-removed omits tools); non-stream `sanitizeToolArgs` all Go branches (Read/Write/Edit/grep/glob/search/fetch/bash/monitor/skill/agent, `proxy_` strip incl. emitted name, search/fetch string unwrap + fallbacks, Go-map re-marshal sorted/float64 incl. non-branch input). Counts up front: recorded **233/233 exact** (131 request + 102 response; 72 hand + 200 generator seed 45123, deduped 272->233 unique; generator `gen_tr45.py` sha256 `ad1106fe…`, Python 3.12.3, fresh-seed rotation from 1234/9876) from real Go @`82f140b` `TranslateClaudeToOpenAI`/`TranslateOpenAIToClaude` via canonical projection wrappers in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr45b`, local only), gate behavior pass 233/233 recorded + cargo **160 tests** (8+22+84+46) in gate report (package-wide recording/coverage checks fail on the other bridged translator exports, out of slice scope), fuzz seed 777001 **226/226** (123 fresh beyond the recorded corpus). Overlap accounting: disjoint from prior 233/248/238/348/261/273 corpora by construction (Anthropic request/response wrappers, different projections/inputs, not re-runs). Hand branches: media order/empty/document-drop/tool-result lift+stringify, inline add/remove/replace/duplicate/order/quirks/nameless, sanitize every branch + aliases/wrappers/fallbacks/truncated/raw. Three-way: decolua @`44e0aa4ffabc` JS `open-sse/translator/request/claude-to-openai.js:197` image base64, `:241` tool-result lift — same as Go; JS has no document/inline-edits handling and `open-sse/translator/response/openai-to-claude.js:15` carries only the Read sanitize branch — Go's wider set wins. Divergences decided/documented: image `url` source retained (Go/JS drop; excluded from recorded corpus, cargo-tested), tool-result non-array object content re-stringified compact (Go forwards raw bytes incl. spacing; excluded, raw unavailable after Value parse), Go map-iteration any-string fallbacks run sorted-key deterministic. DSML + pricing-cost + model echo done (TR4/TR5 complete except named remainders below): non-stream DSML extract/strip ported hand-matcher (no regex dep) — bar spellings ASCII/full-width/double-vertical one-or-two deep space-padded, invokes promote to `tool_use` after structured calls with empty id, name as-is (no sanitize/`proxy_` strip), parameters sorted-name/last-wins/string values, incomplete invoke/parameter and stray closers per Go scrubber, prose trimmed only when a marker was present, stop_reason still from finish_reason; model echo is Go `resp.model` else `claude-3-5-sonnet` (JS `MODEL_FALLBACK` `unknown` at `open-sse/translator/schema/defaults.js:4` loses, caller-resolved id no longer echoed over upstream name); pricing-cost: Go `StampCost` (`internal/translator/types.go` @`82f140b`) leaves `cost`/`cost_details` unset when the priced total is zero or the model is unpriced, so every free lane served here (big-pickle, `cline-free/`, `-free`/`:free`) omits cost exactly as Go — verified recorded, no rate invented. Counts up front: recorded **227/227 exact** (69 hand + 160 generator seed 90210, deduped 229->227 unique; generator `gen_tr45c.py` sha256 `b9bc2363…`, Python 3.12.3, fresh-seed rotation from 45123/777001) from real Go @`82f140b` `TranslateOpenAIToClaude` (pricing seed provider oc/kilo by lane, model = resp.model) + `ChatResponseToResponses` + Anthropic request via projection wrappers in a throwaway 9router-go copy (evidence `~/workspace/scratch-9router-tr45c`, local only; render projection drops minted ids/model/item-status — Go completed response carries no model field), gate behavior pass 227/227 inputs-origin recorded + cargo **162 tests** (8+22+84+48) in gate report (package-wide ported/size/error-case checks fail on the other bridged translator exports, out of slice scope; generated-mutation diffs on request/render wrappers are out-of-slice shapes, no inputs-origin diffs), fuzz seed 31337 **160/160** fresh beyond the recorded corpus. Overlap accounting: disjoint from prior 233/248/238/348/261/273/233 corpora by construction (DSML/pricing/model/usage-twin inputs, different seed/projections, not re-runs). Hand branches: DSML every bar spelling, tool_calls wrapper, multiple invokes, duplicate/sorted/string params, unnamed invoke/parameter, incomplete invoke/parameter, stray closer, unknown element, single-quote/data-name/unquoted attrs, structured+DSML order, finish stop/tool_calls/length, array content, reasoning+DSML; model present/empty/missing; pricing free/unknown omission; usage-twin cached/creation/reasoning/fold/total-ignored; malformed base64 forwarded verbatim (no decode). Three-way: decolua @`44e0aa4ffabc` `open-sse/translator/webTools.js:21` DSML invoke/parameter dialect and `deepseekWebTools.js:462` wider web-tool variants — Go's Anthropic-lane spelling set wins; JS pricing `open-sse/providers/pricing.js:448` `getPricingForModel` free-namespace zero agrees with Go omission. Pax TR4/TR5 critique folded in: media bounds — base64 is never logged and never verbatim in activity (activity `Event`/`Input` carry no content/body fields, translator has no print/log sites, server log sites print no bodies; checked this slice), size caps vs Go stated plainly: Go caps only the URL-prefetch inline conversion (`image_prefetch.go:214` 15MB raw -> 20MB base64, `ErrPrefetchPayloadExceeded`), Anthropic media conversion itself is uncapped in Go/JS and here (request body cap is the server's), malformed base64 fixtured recorded (forwarded verbatim, upstream rejects); inline `tool_addition`/`tool_removal` trust boundary ledgered as accepted Go parity — history blocks are client-supplied content, any turn carrying them can add/replace/remove declared tools for that request only (no persistence, no cross-request scope, removal can drop a declared tool, addition can override its schema), same origin/scope/removal semantics as Go `request_toolcalls.go:168`, risk accepted because the client already controls the declared `tools` array it could have sent directly; divergences classified/decided — image-url retention is a deliberate improvement with fetch/privacy implication stated (downstream may fetch the URL the client supplied: SSRF/tracking surface moves to the upstream, Go/JS drop loses the image silently; Jayden acceptance pending), tool-result re-stringify exclusion stands (raw bytes unavailable after Value parse), sorted-key deterministic fallbacks are an improvement over Go map iteration; stream-lane sanitizeToolArgs asymmetry (non-stream sanitizes, stream does not yet) is a named gap expiring at TR6 buffered tool close. Remaining TR4/TR5 named remainders: paid-model pricing tables + non-zero `cost`/`cost_details` stamp (Go `internal/pricing/tables.go` 520 lines / JS `pricing.js` 541 lines not ported; a priced model e.g. `claude-3-5-sonnet` or pattern-priced `z-ai/glm-5.3-free` under a paid seed would stamp in Go and omits here — excluded from corpus, not hidden), stream-lane DSML + sanitizeToolArgs + pricing seed (closed by TR6 below; paid tables remain). Provider wire untouched, bind gate/auth off intact. |
| Provider unit (Zen/Kilo) | anomalyco/opencode @`0c3831e` + Kilo-Org/kilocode @`c1579ec` + decolua/9router @`44e0aa4` + 9router-go @`82f140b` + bansos-router-go provider scope only | **partial** | Counts up front: cargo **165 tests** (8+25+84+48, was 162; +3 provider fixtures: rotation matrix/gate shape, Kilo isFree/headers, Kilo identity persistence/0600); no Go recording this unit — new behavior is upstream TS evidence (file:line below), not Go-recorded, no exact claim. Pax provisional verified vs actual clones; differences reopened scope before implementing: (1) Zen catalog `/inference/v1/models` **refuted** — upstream catalog is `https://opencode.ai/zen/v1/models` (`packages/data/core/src/domain/catalog-identity.ts:4`, 5-min cache + stale fallback; `/inference/v1` in clone is Fireworks), inference base stays `https://opencode.ai/inference/openai/v1`; price-zero free detection stands (`zen_entry_is_free`, price evidence first, `-free` fallback, big-pickle seed + cost-0 fixture; upstream `FREE_MODELS` incl. big-pickle `model-normalization.ts:36`); catalog TTL landed: 5-min TTL, stale served on refresh failure, seed only before first success, single-flight serve-stale. (2) Affinity: upstream `packages/core/src/session/model-request.ts:538-551` + `affinity.ts` (parent ?? fork ?? id; children share parent) — `x-session-affinity` and `x-session-id` both = affinity (parent/root), added missing `x-session-id`, rotation no longer overwrites it with the rotated session; stable per conversation. (3) Gate audit all Zen free paths: chat + responses transforms force `stream:true`, fingerprint read+shell tools, `<env>` system block (responses env rides messages->instructions conversion, retained in transformed body); folded non-stream is server-side fold of forced-stream SSE, upstream always streaming; model-test probe and combo members ride the same `execute_zen` machinery; TR0 caller-tools stays Zen-scoped. Outbound shape self-check (`gate_shape_ok`: stream + env + read/shell) gates rotation. (4) **429 rotation KEPT as Jayden improvement, refined** (`rotation_decision` matrix fixtured): shape-invalid -> no rotate; `x-should-retry: false` -> no rotate; daily-limit body or Retry-After >1h -> no churn, failover (Kilo/combo) or client sees it; session/identity/fingerprint-shaped body -> rotate once; Retry-After <=2s -> wait then rotate, >2s -> honour via failover/client, no rotate; otherwise rotate, bounded `MAX_ZEN_ROTATIONS=3`; uniform 429 indistinguishable from quota stated — rotation cannot prove which, bounded attempts cap churn. Kill-switch `ROUTER_ZEN_ROTATION=off` stands. (5) Kilo: upstream gateway base moved — chat/catalog now `https://ai-gateway.kilo.ai/api/v1/{chat/completions,models}` (`packages/kilo-gateway/src/api/constants.ts:19,37,65-66`; legacy `api.kilo.ai/api/gateway/*` was bansos/9router shape, device probe owed on new base); `isFree` is upstream free field (schema `models.ts:39`, anonymous selection `provider.ts:1200-1201`) — explicit `isFree`/`kilo-auto/free` decides, bansos pricing-zero/`:free` only fallback when absent; anonymous chat `Authorization: Bearer anonymous` confirmed upstream (`constants.ts:89-90`, Pax no-bearer provisional half-refuted), anonymous catalog omits Authorization (`models.ts:248`) — landed both; headers upstream shape: UA `opencode-kilo-provider`, `x-kilocode-editorname: Kilo CLI`, `x-kilocode-mode: code`, `http-referer: https://kilocode.ai`, `x-title: Kilo Code`, stable persisted `x-kilocode-taskid` (caller session id when present, else persisted; never rotated, `request.ts:263`) + `x-kilocode-machineid` (persisted UUID, `identity.ts:32-52`) in `kilo-identity.json` 0600; per-IP anonymous free limit confirmed (`gateway/usage-and-billing.md:82-85`) — rotation does not help Kilo, no churn, pacer now paces all non-paid models (shared per-IP bucket), paid exempt; paid lock is model-only (paid model without key rejected, free lanes untouched). (6) Zen identity: local DB stale fallback stands (rotated file -> adopt new local DB session -> local DB -> plain file -> synthetic fallback, 30s cache), identity file now 0600, kill-switch above. Shared-path touches explicit (Pax blocker rule): `router-server/src/lib.rs` catalog TTL state + Kilo catalog/chat header wiring + caller task-id extraction, `dashboard_api.rs` Kilo fetcher URL constant — provider/catalog paths only, no translator/combo/dashboard semantics changed; bind gate/auth off intact; Zen Bun ClientHello client untouched (header/catalog/logic only, JA4 `t13d1713h1` not regressed by construction, no capture needed). TR remainder critique folded: DSML malformed/forgery trust boundary — DSML is model-output text promotion, any upstream/model text carrying invoke markers becomes `tool_use` (same as Go), malformed/incomplete invokes scrubbed not promoted, no client-history trust added, promoted calls carry empty id and unsanitized name exactly as Go; paid absent-cost surfaces stated — Anthropic non-stream omits `cost` for priced models until pricing tables land (named remainder above), stream/Responses surfaces carry usage without cost stamp; model echo honesty — Anthropic echo is upstream `resp.model` else `claude-3-5-sonnet` fallback, never caller-resolved id dressed as upstream. Named remainders: Kilo catalog stale-on-429/backoff parsing (TTL stale-on-failure covers catalog generally; Retry-After-specific catalog backoff not ported), Kilo chat filter divergence (upstream hides models explicitly lacking `tools`; ours requires text-only output modalities), device probe owed (new Kilo base live, Zen affinity headers live, 429 shape). Pax ledger partials (TR6 unit, verified): file:line refutations re-checked — opencode clone @`0c3831e` present (`~/workspace/.tmp/opencode-research`), `packages/data/core/src/domain/catalog-identity.ts:4` `ZEN_MODELS_URL = "https://opencode.ai/zen/v1/models"` exact; kilocode pin `c1579ec` is **absent** from the local clone (head `4003cc2`), lines verified at head instead and match the cited pin lines: `constants.ts:19` ai-gateway base, `:37` `KILO_AI_GATEWAY_BASE`, `:66` `KILO_OPENROUTER_BASE` (cited 65-66), `:90` anonymous key (cited 89-90), `models.ts:39` `isFree`, `models.ts:248` conditional Authorization (anonymous catalog omits it) — pin-exact kilocode lines rest on the provider unit's clone, stated not re-verified. Affinity state plainly: **both landed** — `x-session-affinity` and `x-session-id` both carry the affinity (parent/root) value in `zen_identity.rs` (header list + insert sites), rotation does not overwrite either; neither refuted nor dropped. Spot-check scope per provider criterion 1-6: (1) catalog URL/TTL/price-zero, (2) affinity headers, (3) gate shape on chat/responses/probe/combo paths, (4) 429 rotation matrix, (5) Kilo base/isFree/anonymous/headers/task-id/machine-id/pacer, (6) Zen identity fallback + 0600 + kill-switch — each named with its evidence above, no criterion silently widened. Rotation bound rationale: `MAX_ZEN_ROTATIONS=3` — one rotation proves a burned session, a second covers a colliding fresh identity, a third is the last cheap probe; beyond that a uniform 429 is quota-shaped and churn only multiplies load/latency before failover (rationale now in the const doc comment); daily-limit zero-rotations fixture exists (`rotation_matrix`: daily body at rotations=0 -> `NoRotate("daily-limit")`, no new fixture needed). Device-partial named: next device batch must capture the **full stream to file** for parity tool/terminal/blank-name (TR2/TR3) and Anthropic media/inline/sanitize (TR4/TR5) plus this TR6 stream lane (buffered tool delta, DSML flush, usage split) — partial/head-truncated captures do not close these. |
| TR0.1/C1.1/F1.1 research follow-ups | — | **done** | Kilo fold passthrough (`FoldTools::Passthrough`; Zen `None` still drops injected) — before: Kilo non-stream SSE fold with no caller tools dropped tool calls like Zen; after: verbatim. Before/after fixtures: `streamed_chat_reply_filters_injected_tools` (Zen drops `shell`, finish stop), `streamed_kilo_reply_keeps_tool_calls`, `folded_kilo_reply_keeps_tool_calls` (Kilo keeps `shell`+`tool_calls`), remaining dead surface deleted (translator `restore_bridged_calls`/`mcp_alias` duplicates, utf16 helpers, `body_key_order`, `names`, encoder `usage`/`finish_reason`), plugins dual-read flat canonical + migrate-on-save flatten, sticky strategy honoured (limit from comboStrategies/global). |

## Bansos elimination plan (Jayden 2026-12-22, no deferral)

Jayden verbatim: "No any bansos-router-go except providers logic
zen/kilo, drop everything that's not reliable to 9router".
Enumerated remaining bansos-derived surface outside Zen/Kilo
provider logic, smallest-risk first. Each unit: rust-anything
record from real 9router-go handlers/functions @ `82f140b`,
three-way decolua/9router check (full clone needed — sparse ref
has no `src/`), diff exact, gate, fuzz, tests, fmt/clippy
`-D warnings`, sandbox probe, ledger+CHANGELOG same push.
Zen/Kilo bansos improved logic stays, reachability-scoped only.

| # | Item | Category / reachability | Absorbing unit |
| --- | --- | --- | --- |
| 1 | `/healthz` own route (neither source), `x-bansos-client`/`x-bansos-no-failover` inbound aliases, `pi-bansos` UA harness match | drop; shared routes/headers | **this unit** — `/health`+`/api/health` both kept (Go `router.go` registers both, vendored UI probes both) |
| 2 | Translator dead surface (**TR0 done**): jsonv helpers, `parse_chat_turn`, dead SSE/recording helpers, translator `mcp_alias`/`restore_bridged_calls` duplicates; caller-tools/filter leak to Kilo | drop/scope; shared chat/messages/responses | TR0: scope filter+caller-tools to Zen attempts (Kilo behavior change, called out), delete dead |
| 3 | `value`/`json_string`/`ordered` (jsonv/ordered marshal) | keep, re-scope Zen/Kilo infra (gate fingerprint, Kilo payload, catalog) — not translator | TR0 docs/scope; dead exports dropped |
| 4 | Responses endpoint lowering (`parse_responses_turn`, `responses_endpoint`) | shared `POST /v1/responses` | TR2: Go `ResponsesToChatRequest` group + handler error mapping (allowed-tools/missing-role 400s) |
| 5 | Anthropic request/response (`anthropic.rs`) | shared `POST /v1/messages` | TR4/TR5: Go `TranslateClaudeToOpenAI` (pruned) / `TranslateOpenAIToClaude`; pricing-cost: paid tables + stamp landed (paid pricing unit below) |
| 6 | Stream encoders (Anthropic/Responses) | shared streams | TR3/TR6: Go responses/claude stream groups, instance state, buffered wiring kept |
| 7 | Zen responses-wire encode/decode (`chat_to_responses_body`, `to_chat_response`, `ChatStreamDecoder`) | Zen-only wire | TR7: Go executor `buildResponsesBody`+codex stream decode, or keep bansos scoped — decision in unit |
| 8 | Config shape/normalize (`config_store`, bansos file fields: retry/combos/plugins/security/local-upstream/kilo key) | stored state, dashboard raw map already Go-shaped | C1: dual-read bansos fields, canonical Go/settings write, migrate-on-save, upgrade fixture from Jayden stored shape (combo/fast, port 17070, bind, retry 2/15s, body, security normal/redact); no silent breakage |
| 9 | Combo failover/retry (`failover.rs` + forward driver) | shared forward path | F1: Go combos/resilience/modelbreaker decision cores recorded; error messages Go-shaped |
| 10 | Activity store (`activity.rs` month JSONL + rollups) | stored state, usage reads Go-shaped | A1 dual-write + read-switch landed, device PASS 2026-12-24 at `f070abe` (rows above); J1 JSONL writer removal landed e0a36e7 2026-12-27; J2 doctor/report/env/fresh-install sqlite-only wording + corrupt-DB quick_check ERROR + RTK suffix DB-only done locally 2026-12-27, device-pending; ROUTER_ACTIVITY_DB kept registered as deprecated ignored no-op (=off warns in doctor/log, never selects JSONL) |
| 11 | Dashboard helpers (`dashboard.rs` relay/harness/usage extraction) | shared | absorbed by F1/A1; relay state dropped if no Go counterpart in scope |
| 12 | Non-loopback bind gate (auth off) | security | **done 2026-12-23** Jayden decision: refuse non-loopback unconditionally while auth off; `unsafeAllowNonLoopbackBind` dropped (warning on load, removed from normalize/start-args); gate in `Config::ensure_loopback_bind`, enforced in `serve` + `start --bg`, doctor prints gate state; 0.0.0.0/:: refused, 127/8+::1 allowed. **Device PASS 2026-12-23 08:53 WIB at `6c2221a`**: CI run `51221386430`, artifact sha256 `64851b51…`, attestation verified on device; `ROUTER_HOST=0.0.0.0` start refused exit 1 with loopback-only wording, loopback start ok, `/health` ok, doctor `bind gate: loopback only (auth off) — ok`, fingerprint JA4 `t13d1713h1` unchanged |

Ordering (Pax critique accepted 2026-12-22): combo execution
fix jumps the queue — F1 acceptance is outcome-based: a combo
whose members are `oc/…`/`kc/…` executes, and combo strategy
(fallback/round-robin/etc. as stored) is honoured, pinned by
fixtures. Translator series is TR0–TR7 (bind gate carries no
T-name and must not drift to the end). TR0 Kilo behavior change
(caller-tools/filter Zen-only) ships with before/after fixtures
and an explicit callout. Translator dependency order: TR0 dead
surface first (shrinks recording surface), then endpoint
lowering (TR2) before stream encoders (TR3/TR6) because encoders
consume lowered turns; Anthropic request (TR4) before response
(TR5) mirrors handler flow; Zen wire (TR7) last, reachability
already Zen-only. Exact-diff pass bar per TR unit: recorded
cases diff exact (documented remainder only for minted
ids/timestamps normalized), gate pass, fuzz remainder explained,
no provider wire regression. C1/A1 dual-read/write naming:
read bansos + canonical 9router names, write canonical only,
migrate-on-save with backup+marker; activity dual-write cutover
exit condition: one full device-verified release on Go-shaped
usage reads, then JSONL writer removed in named follow-up.
rusqlite bionic spike runs early/parallel, before C2 (SQLite
config/activity), so bionic link risk is known before design
commits. Status 2026-12-23: **no rusqlite/SQLite dependency in
the tree yet** (grep-verified; only Zen identity sqlite-order
helper) — no shim, so no build-vs-runtime split and no
absent-library behavior to define today; `doctor` has no
SQLite line. Spike acceptance when it lands: bundled vs
system lib decision recorded, exact SQLite version + CVE
check in ledger, absent/corrupt DB behavior (explicit error,
never silent empty config), doctor reports version + path. Pin decolua/9router commit per unit (full clone;
44e0aa4 was health unit). Provider regression bar (Jayden
2026-12-22): Zen/Kilo request shapes/headers/fingerprint
JA4 `t13d1713h1`, 429 rotation, retry and failover semantics
unchanged; wire-byte fixtures before/after each unit, no
provider regression accepted. Bansos scope boundary (Jayden
2026-12-22): bansos logic is taken ONLY for Zen/Kilo provider
request construction, fingerprint, identity rotation on
failure/429 (identity generation, rotation triggers, fresh
identity per attempt exactly as bansos, fixtures pinning the
rotation sequence), and 429/error failover+retry within the
provider lanes. Everything else is 9router-go/JS. Where
failover crosses combo level, combo semantics are 9router;
provider-lane retry/rotation stays bansos.

Translator sizing (2026-12-22): Go `internal/translator` is
20,999 prod lines across all providers — do not port wholesale;
relevant pruned surface ~5.5–6.5k Go lines, ~6,000–9,500 recorded
cases over TR1–TR7. Unknown-field loss under Go typed structs and
Zen gate byte-exactness (`value`/`ordered` stays final encoder)
are named risks per unit.

RTK rework R0 (2026-12-25): pin/fixtures/license ledger in
`docs/rtk/README.md`; current Go/JS RTK stays live until R6.
RTK rework R1 (2026-12-25): TOML schema-v1 engine core in
`router-server::tokensaver::rtk` adapted from rtk-ai/rtk v1.4.0
`src/core/toml_filter.rs` (Apache-2.0, NOTICE), not wired into the
request path, no embedded catalog (R2), legacy JSON RTK live until
R6. Record/replay: R0 corpus 151/151 byte-exact (upstream verify
trimming; 149/151 untrimmed) against test-only fixture definitions
extracted verbatim at pin; synthetic stage/validation edges +
bounded fuzz fail-open/never-worse. Detail in `docs/rtk/README.md`.
RTK rework R2 (2026-12-25): 62 TOML filters vendored verbatim from
pin `src/filters/` into `tokensaver::rtk::filters/` (Apache-2.0,
NOTICE, hash manifest `docs/rtk/builtin-filters.sha256`), embedded
via alphabetical `include_str!` concat with schema prepend exactly
as upstream `build.rs`, compile-once static `builtin()` registry +
inventory metadata, zero load/shadow warnings, corpus replay
151/151 verify-trim (149/151 untrimmed) against the production
catalog, R0 test-fixture concat deleted. Not wired into the
request path; legacy JSON RTK live until R6. Detail in
`docs/rtk/README.md`.
RTK rework R3 (2026-12-25): git/gh/glab + system read/search
handler families in `router-server::tokensaver::rtk::handlers`
adapted from rtk-ai/rtk v1.4.0 Apache `src/cmds/` (text-only),
pure command+output transformers, handler-before-TOML routing,
unknown passthrough, safety shell (cap/never-worse/fail-open/
stderr preserved/no retention). 19 claimed names (14/50
reserved), byte-exact on shaped output, semantic plain-output
mapping with divergence table in `docs/rtk/README.md`. Not
wired into the request path; legacy JSON RTK live until R6.
RTK rework R4 (2026-12-25): test/build/lint handler families
in `router-server::tokensaver::rtk::handlers::check` adapted
from rtk-ai/rtk v1.4.0 Apache `src/cmds/` (text-only), pure
command+output transformers, handler-before-TOML routing,
unknown passthrough, safety shell (cap/never-worse/fail-open/
stderr verbatim/no retention, failures never hidden).
39 claimed names (15 more reserved, 29/50 with R3; 21 remain
R5), byte-shaped on shaped/native output, semantic plain
mapping with divergence table in `docs/rtk/README.md`. Not
wired into the request path; legacy JSON RTK live until R6.
RTK rework R5 (2026-12-25): package/cloud/system handler
families in `router-server::tokensaver::rtk::handlers::ops`
adapted from rtk-ai/rtk v1.4.0 Apache `src/cmds/` (text-only),
pure command+output transformers, handler-before-TOML routing,
unknown passthrough, safety shell (cap/never-worse/fail-open/
stderr verbatim/no retention) plus secret redaction of
transformed output (stronger than upstream). 14 more reserved
claimed (43/51 with R3+R4; recount: reserved list has 51
entries, not 50), 8 CLI-meta excluded with reasons, cmds-module
map 71/71 and reserved routing table complete in
`docs/rtk/README.md`, byte-shaped on shaped input, semantic
plain-output mapping with divergence table there. Not wired
into the request path; legacy JSON RTK live until R6.
RTK rework R6 (2026-12-25): router integration replace.
`tokensaver::rtk::integration::compress_messages` wired in
`forward::attempt` (bypass -> RTK -> personas once/request,
fusion no double count); legacy `rtk.rs` (2,786 lines) + 68
JSON filters deleted, F21 closed. Command metadata required
(chat/Responses/Anthropic tool-call matching), unknown/no
command verbatim passthrough, protected/error skip, no size
floor, fail-open, transformed output + appended stderr
secret-redacted, passthrough verbatim. Stats keys original
handler/filter names, estimator unified bytes/4 (totals
discontinuity vs legacy dual estimator; persisted marker
R7). Intensity levels deprecated/healed on/off; test/filters
API compat fields over TOML+handler catalog (62+82);
dashboard panel toggle/catalog/command test bench. Cargo
401 (400-6+7), corpus 151/151. Ledger: `docs/rtk/README.md`.
RTK rework R7 (2026-12-25): config/stats/API/UI/doctor
migration. Sparse per-filter enable map `rtkFilterEnabled`
(default all enabled, 144 catalog ids, disabled verbatim
passthrough in request path + test bench), legacy
rtkFilters/rtkCategories mapped namesake/prefix/family,
dead knobs dropped logged, heal on settings write/import
(export healed, no marker invented), persisted stats
marker v2 bytes/4 (totals preserved, discontinuity
stated), compression analytics `rtkGain`, panel gain +
catalog search/kind/toggles, doctor `rtk:` counts line.
No new routes; auth/CSRF gate unchanged. Ledger:
`docs/rtk/README.md` R7.
RTK rework R8 (2026-12-25): user/project TOML filters +
SHA-256 trust (Jayden: ship it). Original registry order
project -> user -> builtin mapped in-router: user
`<data_dir>/rtk/filters.toml`, project raw setting
`rtkProjectFiltersPath` (filters.toml path, relative
anchors at data dir, no escape), trust pins in
`<data_dir>/rtk/trusted.json` 0600 atomic, statuses
missing/untrusted/trusted/changed/invalid, only trusted
sources merge ahead of builtin, untrusted/changed/
invalid silently skip (fail-open, corrupt trust store =
builtin-only). Namespaced `user:`/`project:` ids for
enable map + stats; shadow-builtin/handler/reserved
warnings; containment (basename + canonical root,
symlink escape rejected) and file/filter/regex bounds;
warnings never echo content. API: filters `sources` +
custom catalog entries, bench `source`, new
`POST /api/tokensaver/rtk/trust` under dashboard
auth/CSRF gate; panel trust list/actions + project path;
doctor per-source counts. Reload content-hash cache per
request (mtime+length missed same-length trust/edit
inside one coarse Android mtime tick, device FAIL
2026-12-25; trust/revoke invalidate outright), fresh
on dashboard/trust. Ledger: `docs/rtk/README.md` R8.
RTK rework R9 (2026-12-25): fuzz/perf/ledger/device
prep. Deterministic fuzz +14,100 cases (handlers
6,000, TOML soup 4,000, custom trust churn 600,
integration shapes 3,000, check never-hide 500) over
the R1 4,000; invariants no-panic, unknown verbatim,
never-worse, transformed secret-free, failures
preserved. Three bugs found+fixed with fuzz as
regression: pytest FAILED lines outside sections
dropped, secret redaction first-separator-only leak
on joined lines, Bearer token split across lines.
Perf local release: registry compile 15.6ms once,
git-status 0.206ms, cargo-test 0.037ms, 1MiB log
1.44ms (25ms cap), unknown 0.042ms, custom cache
4.4us. Final ledger + divergences + device checklist
in `docs/rtk/README.md` R9; device batch
`rtk-device-batch.fish` prepared, device PASS pending
Jayden run (no Actions dispatch by Snap).

## TOTP T1 — crypto + store (2026-12-26)

Jayden chose TOTP next, hardened-sealed over Go parity.
Spec: 9router-go `internal/auth/totp.go` @ `82f140b`
(Pro-sourced; decolua JS has no TOTP) + shipped UI shapes.
T1 is crypto+store only; endpoints/login reorder is T2,
device batch T3. `auth/totp/` (mod = RFC 6238 SHA-1/6/30s/
±1, hand-rolled HMAC RFC 2104 + base32 RFC 4648 over the
`sha1` crate 0.11.0 latest; store = `Store` impl split for
the 800-line cap). Schema additive on `dashboard_auth`
(totp_enabled, sealed secret/pending pairs, pending/created
ms, last_counter) + `totp_backup_codes(hash, pending)`
table. Divergences from Go, all Jayden-approved: secret
vault-sealed (setup refuses 503-bound `Unavailable` with no
usable master, never plaintext), sealed-unopenable fails
closed (error, audit `totp-unreadable`, CLI reset recovers;
Go silently disables), verify returns matched counter and
the store enforces single-use replay (enable seeds it),
pending setup expires in 10 minutes, backup consume is
constant-time compare + atomic delete, undashed 8-char
backup paste accepted, CLI reset clears all TOTP state
(audit `totp_cleared`). Backup codes Go-exact: 10 ×
XXXX-XXXX unambiguous alphabet, SHA-256 of normalized code.
Tests: RFC 6238 recorded vectors, RFC 2202 HMAC, RFC 4648
base32 + Go tolerance, window/shape, seal round-trip with
no plaintext in DB bytes, wrong-master fail-closed,
no-master setup refusal, pending expiry, replay rejection,
backup single-use, pre-TOTP DB migration, reset clears.

## TOTP T2 — endpoints + login (2026-12-26)

Stub replaced: `GET/POST /api/auth/totp` real (Go/UI
shapes exact: setup `{secret, otpauthUrl, backupCodes}`
shown once under no-store, enable `{"enabled":true}`,
disable `{"enabled":false}`, already-enabled/unknown-
action/invalid-JSON/enable/disable error bodies Go-exact),
login verifies `totpCode` only after the password and
before backoff-clear/rotation/session (401
`totpRequired` + remaining, 429 keeps `totpRequired`).
Divergences beyond T1: setup requires login on with a
changed password (400 naming it; Go arms under
login-off/default), enable/disable wrong codes share the
login backoff bucket (5×401 then 429, correct code still
works), enable/disable revoke other sessions (caller's
kept), sealed-unopenable login/setup answers 503
fail-closed, audit `totp-login-ok`/`totp-login-fail`
counts only, doctor line carries TOTP on/pending/
unreadable (+ dormant-while-login-off), CLI reset summary
names TOTP cleared, recorded shapes re-recorded
(`totp-get` fields, `totp-login-fail/locked`). Auth store
vault now comes from the resolved config vault (env-file
merged) and syncs on vault rotation, so new setups seal
under the rotated master. Handler tests: full
setup→enable→login→replay→backup-once→disable flow,
revocation, CSRF/no-session, export/settings carry no
TOTP material, rotation not applied on TOTP failure,
password-wrong never reveals `totpRequired`, guessing
bound + lockout shapes, sealed-unopenable 503. Device
batch is T3.

## Custom providers C1 — store/vault/CRUD (2026-12-26)

`providers.sqlite3` (0600, WAL/FULL, coalesced backups
retention 3): typed `nodes` + `connections` tables, keys
vault-sealed per connection (no master -> create refused
named, never plaintext; sealed-unopenable -> 503 named,
material preserved; vault rotate rewraps + syncs).
Node CRUD Go/UI shapes: create 201 `{node}`, defaults
openai `https://api.openai.com/v1` / anthropic
`https://api.anthropic.com/v1` (anthropic `/messages`
stripped), prefix/name conflicts 409
`PREFIX_CONFLICT`/`PROVIDER_NAME_CONFLICT`, reserved
prefixes refused, blank prefix auto slug uniquified,
suffix rename refused v1, prefix change rewrites combos +
key allowlists. apiTypes: openai `chat` +
anthropic-compatible only (Jayden pick); responses/
custom-json/embedding/OAuth/catalog-key providers stay
named 501. Connection create rebuilds psd from the node,
name conflict 409 unless overwrite, duplicate key 409
`duplicate` unless replace, blank-key update preserves,
keyless rows disabled. SSRF shared guard: metadata always
blocked; private/loopback only per-connection
`allowPrivateNetworking` AND dashboard login on (node
validate + providers/validate aligned, DNS answers
checked). Availability consults the store. Delete node /
last connection prunes combo members under the prefix;
key allowlists are NOT pruned in C1 (empty allowlist means
unrestricted today, so pruning could widen access — C2
must make set-empty fail-closed first). Export carries
`providerNodes`/`providerConnections` sanitized (masked
only); import recreates keyless disabled rows, skipping
existing. Doctor counts line. No routing/sync yet (C2).

## Custom providers C2a — model sync/catalog (2026-12-26)

Provider-direct sync per custom node, same lanes machinery:
cache key = node id in `provider-models.json`, cached
`ModelDef` id = bare upstream id, `source = prefix`,
`paid = true`; `catalog_snapshot` publishes
`{prefix}/{bare}`. Enabled = at least one active
connection; never-synced serves nothing (labeled
`never-synced`, no static fallback), stale keeps last
good. Fetch: `endpoint(base_url, "models")`, first active
connection by priority, key via `connection_key` (keyless
= no auth header), anthropic `x-api-key` +
`anthropic-version` else Bearer, SSRF `check_base_url`
(private only opt-in + login) + shared DNS-answer recheck
(extracted from the validate probe), plain client, no
redirects, kilo timeouts, no free filter
(`parse_generic_listing`, now reading anthropic
`display_name`). Sync dispatch by node id (unknown
provider errors, never Kilo fallthrough); manual
sync/refresh accept node id or prefix, empty provider
includes nodes, disabled skipped; per-node
`modelAutoSyncProviders` keys are node ids (plausible-shape
validated, junk refused); connection create spawns a
background sync. Prune: custom prefix judged only after
first sync; dead combo member replaced by first supported
same-node model (prefix preserved) else removed; disabled
bucket + deprecations judged; dead custom allowlist
entries pruned and all-dead fails closed on
`{prefix}/__deleted__` (node delete rewrites allowlists
to the sentinel, drops the disabled bucket, evicts the
cache entry). Listing: inventory group per node
(provider=prefix, id=node id), routable/`/api/models`
append enabled synced models (disabled excluded, pricing
unknown omitted), meta/caps/route-check resolve custom
prefixes, provider-models by node/prefix/connection id
returns bare synced ids. Doctor lists per-node sync
state.

## Custom providers C2b — forward/routing (2026-12-26)

Resolve: custom `{prefix}/{bare}` exact catalog match only
(`resolve_model` suffix leg is Zen/Kilo-only, so bare ids
never suffix-match a custom node); combo members resolve
the same way; `model_key` is the prefixed id itself.
Security: custom source = prefix under the existing
`upstream_allowed` semantics — non-strict allowed, strict
needs the prefix in `allowedUpstreams` (combo failover
`usable` gate matches). Paid custom models never enter
non-combo closest-shape failover (explicit/combo only).
`send_once` custom branch (hooks pre already ran;
guardrails/tokensavers ordering unchanged): node by
prefix, active connections priority order, failover on
429/5xx/network (last error/reply wins), non-retryable 4xx
immediate, in-memory per-connection cooldown (Retry-After
else 60s; skip cooling unless all cooling;
`ignoreRateLimit` neither marks nor skips), key via
`connection_key` (sealed-unopenable named error, no leak),
plain client, no Zen identity, no operator override or
caller headers. Send-time SSRF: `check_base_url`
(opt-in + login for private) + DNS resolve with every
answer classified via hooks `classify_ip` (metadata/
link-local always blocked; loopback/private only
opt-in + login), client pinned `resolve(host, addr)`,
`no_proxy`, redirect-none, userinfo refused, IP literals
judged statically. OpenAI node: POST
`endpoint(base_url, "chat/completions")`, bare model,
Bearer when keyed, caller stream flag, buffered
status/content-type/body passthrough (reply transform
Zen filter is source-scoped; custom SSE passes through).
Anthropic node: chat->Messages converter + reply->chat
(JSON and SSE) in `router-translator`
`anthropic::upstream` (system/tools/tool_choice/tool
results/images/thinking basic mapping, `max_tokens`
default 4096, stop_reason/usage mapping with cache split);
POST `endpoint(base_url, "messages")` with `x-api-key` +
`anthropic-version`; messages/responses callers ride the
same chat-lowered path. Reply identity
`model_id = {prefix}/{bare}`, `source = prefix` for
activity/pricing (unknown pricing = $0). Last-connection
delete now also sentinels key allowlists like node
delete. Gaps: `reasoning_effort` not re-raised to an
Anthropic thinking budget; Anthropic error bodies pass
through unconverted (message extractable).

## Custom providers C2c — gate + fresh smoke (2026-12-26)

C2 complete locally. Full gate green: cargo test
workspace 471 (server 323, translator 57), clippy
workspace all-targets pedantic `-D warnings`, fmt check,
rustdoc `-D warnings`, zero added suppressions, changed
code files ≤800 lines. Fresh binary + isolated data dir
+ loopback stub upstreams (openai + anthropic
`/models`, `/chat/completions`, `/messages`, stream and
non-stream): seeded login + requireLogin + password
change + re-login, nodes/connections with
`allowPrivateNetworking`, sync both, `/v1/models`
prefixed, chat openai, chat anthropic, messages
anthropic, messages openai, stream openai + anthropic
(chat and messages), combo with custom members, key
allowlist exact-allowed/other-denied (403), node delete
prunes combo, allowlist rewrites to
`{prefix}/__deleted__` sentinel and stays fail-closed
(deleted and other models both 403, never allow-all),
surviving node still routes — 32/32 legs PASS. Device
smoke still pending Jayden's batch.

## Media M1 — embeddings + rerank + moderations (2026-12-26)

Jayden chose the recommended M1 (embeddings + rerank +
moderations ride-along) over embeddings-only. Generic
OpenAI-shaped JSON passthrough to custom provider nodes
only; Zen/Kilo free lanes carry no media and answer a
named 501, never a chat reroute. `custom-embedding` node
type creatable end-to-end (UI shape; `apiType:
"embedding"` normalizes to it, prefix required on
create, id `custom-embedding-<suffix>`, sync settings/
cache keys accepted). Synced embedding models publish
`{prefix}/{bare}` with `kind: "embedding"` on the
catalog row (`ModelDef.kind`, persisted in the sync
cache), `capabilities.embedding` in `/v1/models` +
dashboard list (combo: only when every leaf is
embedding), meta `kind` filled. Chat lane refuses
embedding-kind models terminally (direct named refusal,
combo/fusion members skipped, paid already excludes
closest-shape failover). `POST /v1/embeddings`,
`/v1/rerank`, `/v1/moderations`: client-key auth,
inbound guardrails, governance gate on the requested
spelling (allowlist/quota/concurrency/RPM), combo
member failover on 429/5xx/network over the C2 pinned
SSRF connection walk (Bearer, bare model rewrite,
response `model` relabeled to the catalog id), activity
kind per endpoint with prompt/total usage counted.
Validation: model + input/query/documents required,
item caps 2048/1000/32 named 413, global 2MiB payload
cap unchanged. Outbound guardrails + operator hooks do
not run (chat-shaped; vectors/scores are not prose).
Gaps: images/TTS/STT are M2–M4; provider-specific media
synthesizers out (no catalog media providers); device
batch pending.

## Media M2 — images generations (2026-12-26)

`POST /v1/images/generations` rides the M1 media lane:
generic OpenAI-shaped JSON passthrough to custom
provider nodes only (Zen/Kilo named 501), client-key
auth, inbound guardrails, governance on the requested
spelling, combo member failover on 429/5xx/network
over the C2 pinned SSRF connection walk (Bearer, bare
model rewrite), activity kind `images` with reported
usage counted. Reply passes opaque (`data[].url` /
`b64_json`); unknown request fields pass opaque.
Validation: model + non-empty prompt required, prompt
cap 32,000 chars named 413, `n` integer 1..=8 (Go
media items cap; over = named 413), `size` `auto` or
`WxH` with a 4096px side cap (over = named 413,
malformed = 400), `response_format` `url`|`b64_json`
only. Embedding-kind models refuse the images lane
(and image-kind the embeddings lane) with a named
400; undeclared custom models pass, since most
listings carry no kind. Capability: a synced listing
entry declaring `kind`/`type: "image"` or image in
its output modalities (`modalities.output` /
`architecture.output_modalities`) publishes
`kind: "image"` and `capabilities.imageOutput` in
`/v1/models` + dashboard list (combo: only when every
leaf is image). Gaps: image edits (multipart) ride
M4 with STT; TTS M3; provider-specific synthesizers
out; device batch pending.

## Media M3 — TTS speech (2026-12-26)

`POST /v1/audio/speech` rides the M1 media lane:
generic OpenAI-shaped passthrough to custom provider
nodes only (Zen/Kilo named 501), client-key auth,
inbound guardrails, governance on the model spelling,
combo member failover on 429/5xx/network over the C2
pinned SSRF connection walk (Bearer, bare model
rewrite), activity kind `tts`. Reply is binary audio
passthrough with the upstream content-type preserved;
a reply over 32MiB is a named 502, never served.
`{model}/{voice}` spelling (UI shape) splits only when
the whole spelling does not resolve and its head does
(catalog ids/combo names containing `/` are never
truncated); the suffix fills `voice` when the field is
absent, an explicit `voice` wins, and governance sees
the model spelling so an allowlist entry covers every
voice. `response_format=json` (body or
`?response_format=json`, UI shape) asks upstream for
mp3 and wraps a binary 2xx reply as `{format, audio}`
base64 (format from the upstream content-type); an
already-JSON reply passes through. Validation: model
+ non-empty string `input` required, input cap 4096
chars named 413, `voice` bounded non-empty string
(128 chars), `response_format`
mp3|opus|aac|flac|wav|pcm|json, `speed` 0.25..=4;
unknown fields (`instructions`, ...) pass opaque.
Embedding/image-kind models refuse the speech lane
(and tts-kind the embeddings/images lanes) with a
named 400; undeclared custom models pass. Chat lane
refuses tts-kind models terminally (direct named
refusal, combo/fusion members skipped). Capability:
a synced listing entry declaring `kind`/`type: "tts"`
or audio in its output modalities publishes
`kind: "tts"` and `capabilities.audioOutput` in
`/v1/models` + dashboard list (combo: only when every
leaf is tts). Gaps: STT/image edits M4;
provider-specific synthesizers out; device batch
pending.

## Media M4 — STT + image edits multipart (2026-12-26)

`POST /v1/audio/transcriptions`,
`/v1/audio/translations` and `/v1/images/edits` ride
the media lane as multipart passthrough to custom
provider nodes only (Zen/Kilo named 501), client-key
auth, governance on the model spelling, combo member
failover on 429/5xx/network over the C2 pinned SSRF
connection walk (Bearer), activity kinds `stt`/`images`.
The body is parsed into parts and rebuilt per attempt
with a fresh boundary and the bare upstream model id
(combo members each get their own bare id); filename,
content-type and opaque part bytes are preserved,
unknown fields pass opaque, inbound guardrails scan
the `prompt` text. Caps: per-route body 32MiB (actix
`PayloadConfig` on the resource, global cap unchanged),
each file part 25MiB, at most 8 file items — named
413s. Validation: model + `file` part (STT) or
`image`/`image[]` + prompt (edits) required,
`response_format` json|text|srt|verbose_json|vtt
(STT) / url|b64_json (edits), edits `n` 1..=8 and
`size` auto|WxH 4096px side cap, prompt 32,000 chars.
Embedding/image/tts-kind models refuse the STT lane
(and stt-kind the other media lanes) with a named 400;
undeclared custom models pass. Chat lane refuses
stt-kind models terminally (direct named refusal,
combo/fusion members skipped). Capability: a synced
listing entry declaring `kind`/`type: "stt"` publishes
`kind: "stt"` and `capabilities.audioInput` in
`/v1/models` + dashboard list. Gaps: provider-specific
synthesizers out; device batch pending.

## Sync single-flight collision (2026-12-26)

Media device batch: manual `POST /api/models/sync`
immediately after connection create returned 502 while
every media leg passed — the on-create background sync
was still in flight and `sync_lane` treated the
single-flight collision as a failure. Reproduced
locally with the exact batch sequence (manual sync 502,
background sync success 2ms later). Fix: a concurrent
sync of the same lane waits (50ms poll, 30s bound) for
the in-flight one, then fetches fresh; only a sync
still in flight after the bound errors named. Applies
to every lane/node, not just custom. Regression test
`sync_lane_waits_for_in_flight_sync`; exact media batch
probe ALL PASS 3/3 fresh locally after the fix.

## Tokensaver S1 dedup (2026-12-26)

Cross-turn tool-output dedup ported from Go
`internal/tokensaver/dedup.go` @82f140b: identical tool
results ≥500B (≤1MiB hashed) fold from the second
occurrence to a reference stub (60-char first-line
preview, sha256 prefix, messages-back), first copy
intact, shapes preserved (chat tool / Responses
function_call_output / Claude tool_result, string or
text-part arrays). Error + protected-tool results skip
via the shared RTK integration helpers. Deterministic
fold (prompt-cache safe), byte-gain guard (stub must be
< half payload). Wired after RTK, before style savers,
gated by `toolDedupEnabled` (default off, bypass header
skips); savings stack on RTK's under category `dedup`
(bytes/4 estimator). Go fixtures ported as unit tests
(fold/deterministic/fixed-point/small/byte-gain/
error+protected/all-shapes).

## Tokensaver S2 compact (2026-12-26)

Context compaction ported from Go
`internal/tokensaver/compact.go` @82f140b: estimated
size (bytes/4) over 85% of the serving model's catalog
context window folds aged tool outputs ≥200B into
head/tail summary stubs (3 head + 2 tail lines, or
80/40 chars for few-line payloads), protecting
system/developer, the first user turn, error results,
and the last 2 turn boundaries (plus the tool-result
run feeding the protected answer, Go cutoff rule).
Shapes: chat tool / Responses function_call_output /
Claude tool_result. Window from catalog caps of the
requested model (combo: smallest positive member
window); unknown window is a stated no-op. Wired after
RTK + dedup, before style savers, gated by
`compactEnabled` (default off, bypass header skips);
savings stack under category `compact`.

## Tokensaver S3 injection guard (2026-12-26)
Go `internal/tokensaver/injection.go` flag-only guard is
NOT ported as a second detector set: `injectionGuardEnabled`
(Go default on) maps onto the shipped guardrails injection
detector as a synthetic warn-audit inbound scan. Runs with
`guardrailsEnabled` off / no policy; skipped when the
resolved policy already runs injection (its action
supersedes, one audit row). Never blocks/masks; matched
text never stored. UI toggle in Token Saver states this.

## Tokensaver S4 REA-allow (2026-12-26)
Jayden chose all-incl-REA. Go `rea_allow.go` @82f140b
guidance half ported verbatim (`REAAllowText`): when
`reaAllowEnabled` (default off, bypass header skips),
lawful RE guidance appends to the system prompt before
RTK (Go order), chat/Responses/Claude shapes, idempotent.
Go's safety-paragraph stripping is deliberately NOT
ported (stated divergence; UI copy says existing system
text is kept). Gemini/Kiro shapes unreachable in this
lane (bodies are chat-shaped by forward time).

## Tokensaver S5 headroom external (2026-12-26)
Jayden chose all incl headroom external. Go
`internal/headroom/{client,client_validate,guard,
detect}.go` @82f140b external engine ported:
`headroomEnabled` + `headroomEngine:"external"` POSTs
`{messages,model,config:{mode:"lossy_inline"}}` to
`{headroomUrl}/v1/compress` (default
`http://localhost:8787`, timeout default 3000ms
clamped 100..=30000), last in the tokensaver pipeline
(Go order, bypass header skips), fail-open on every
failure. Guards Go parity: error/protected/unknown
tool results never sent; reply 200 + unskipped + no
CCR markers/hashes + positive reported savings +
preserved count/roles/tool ids/signatures/thinking/
images + >5% whole-body byte gain. Savings ride the
activity category counts as `headroom`. SSRF reuses
the hook dial (resolve/classify-all/pin, no proxy, no
redirects, userinfo refused): loopback allowed
(operator-enabled local proxy, Jayden localhost
allowance), metadata/link-local always blocked,
private LAN needs `ALLOW_PRIVATE_NETWORKING=1`.
Reply capped 8MiB (Go unbounded, stated divergence).
Dashboard: `GET /api/headroom/status` real probe
(Go shape; installed/canStart false, python/path/
version/managedPid null — no process detection),
`GET /api/headroom/proxy/{rest}` dashboard reverse
proxy (GET only, no caller credentials forwarded,
fetch-path rewrite), start/stop/restart/extras named
501. Built-in engine deliberately NOT ported: named
501 gap, status carries the error, UI picker defaults
external and never labels builtin Active. Extras UI
unreachable while `installed` is honestly false.

## Guardrails G1 response-schema (2026-12-26)
Jayden chose all guardrails remainders incl evals +
privacy. Go `internal/guardrails/schema.go` @82f140b
(#2719) ported: the request's
`response_format.json_schema.schema` compiles at chat
ingress (`forward_chat`, before attempts — later stages
may downgrade it, the answer is judged against what
was asked for) and the final reply is judged after the
detector scan, buffered and at stream end. Armed by
the request alone: buffered runs even with no policy
(audit-only flag); only a policy naming the new
`json_schema` detector with action `block` refuses a
buffered reply (451 outbound envelope, activity error
retaining usage/cost); warn/mask/log_only flag (nothing
to mask). Streaming audit-only by construction and,
Go parity, only when a policy engine resolved (Go
builds no stream tap otherwise); a detector-blocked
stream skips the schema check. Tool-call/empty choices
skipped; non-JSON body flagged log-only, never
refused; non-JSON content is a violation. Findings are
locators only (`instanceLocation: keywordLocation`,
cap 10, unlisted count in the audit reason) — validator
messages excluded, they may embed the offending value.
Validator: `jsonschema` 0.67.0 (latest on crates.io
2026-12-26), default features OFF + `offline()` so no
http/file `$ref` resolution ever dials out — remote
`$ref` fails compile and the check is a no-op (Go
registers no loaders), as are absent/uncompilable
schemas. Divergences stated: compiled validators
cached by serialized schema (cap 64, cleared when
full; Go compiles per request), serialized schema
capped 256KiB (Go bounded only by body cap), fenced
answers judged unwrapped locally (Go's jsonfence wire
strip is not ported, the fence stays on the wire),
locator sets differ in shape from Go's
santhosh-tekuri leaf tree (never in content), and the
check rides `guardrailsEnabled` (Rust default-off
divergence stands; Go switch defaults on). Schema
`pattern` runs on the validator's regex engine
(fancy-regex), bounded by the schema/body caps.
UI: `json_schema` detector in the Security catalog
with block/streaming honesty copy.

## Guardrails G2 secret-gate / stored-detail audit (2026-12-26)

Audit proof: Rust stored detail is the typed activity
`Event` only — JSONL, `usageHistory` and `requestDetails`
carry the same counters/labels event; no request/response
bodies, headers or keys are persisted (credential columns
empty, `api_key_display` pre-masked). Go's redaction walk
exists because Go stores the whole conversation; that
surface does not exist here. Remaining exposure: the
event's free-text labels (model, requested model, client,
key name, …) are client-influenced and persisted
verbatim. Go `secret_gate.go` literals +
`HasSecretShape` ported (`guardrails/secret_gate.rs`,
detector-sample sync test), and the always-on secrets
mask (Go `storedSecretEngine`) now runs behind the gate
over every free-text field at record and import time
(`activity/redact.rs`); `api_key_display` excluded (it
would trip the gate on every row, Go `marshalForSecretGate`
parity). Adjacent Go `pii_redact.go` (env-gated stored
payload sanitizer) not ported: no stored payload to
sanitize, stated.

## Guardrails G3 mask-allow restore (2026-12-26)

Go `mask_allow.go` + `scanWith` (#2189) ported: values
the inbound tap masks are recorded in a request-scoped
restore set (`MaskAllow`, in-memory only, Debug shows
count only) threaded chat/messages/responses/playground
into buffered + streaming outbound. Under a mask policy
an echo of exactly an inbound-masked value passes
unmasked (restoration for the sender); unrelated
provider-produced values mask as before; block/warn
never restore. Divergences stated, safer: restored
findings are dropped instead of Go's redaction-rewrite
to the original (which would enter audit serialization
here), so originals never reach audit/log/disk; every
masked span original is collected (Go collects applied
first spans only). Media lanes drop the set (no outbound
guardrails tap there).

## Guardrails G4 privacy placeholders (2026-12-26)

Go `masking.go`/`masking_pipeline.go`/`masking_middleware.go`
(unwired in Go at pin — no call site, no setting) wired
here at Jayden's explicit choice: `privacyMaskingEnabled`
default off, Security-panel toggle. Detected PII/secrets
leave as stable `{{KIND_8hex}}` placeholders (SHA-256
suffix, same value = same placeholder across requests);
reply placeholders restore after outbound guardrails +
post hooks (Go restore-writer order), incl. placeholders
split across consecutive SSE delta strings
(content/text/arguments/thinking). Reverse table is
request-scoped memory only (Debug count-only; activity
stores no body). Divergences stated: detectors are the
built-in pii+secrets set independent of policy resolution
(Go resolves a policy engine and 503s without one —
enabling here works standalone); oversize/non-object
fails closed 503 (Go forwards over-cap unmasked; plan
recommendation); structural top-level fields and object
keys are not masked (inbound-masking parity); placeholder
collision extends the hash instead of Go's first-wins
loss; media lanes excluded (no restore path, embedding
semantics). Forged placeholders restore only values
masked in the same request.

## Guardrails G5 evals store+runner (2026-12-26)

Go `handlers/dashboard/evals.go` + `db/evals.go` +
`evals_builtin.go` @82f140b: 7 builtin suites / 44 cases
embedded as data (never persisted, custom ids cannot
shadow), custom suites + runs in `evals.sqlite3` (0600
WAL/FULL, JSON blobs), CRUD `/api/evals[/suites[/{id}]]`,
`POST /api/evals/run` sequential dispatch through the
production chat path (kind `eval`; routing, guardrails,
governance, activity attribution real; optional
`apiKeyId` resolved to an active unexpired key identity,
never trusted). Grading exact / case-insensitive
contains / regex (≤512B, linear-time) / custom+unknown
failed named; snippet 240 chars; failing case never
aborts; caps 200 cases, 32 messages, Go field limits.
UI landed in G6.

## Guardrails G6 evals UI (2026-12-26)

New Evals tab (`/dashboard/evals`, Advanced Features):
builtin/custom suite lists, case detail, run controls
(suite-default / model / combo target, optional API-key
attribution), per-case results, recent runs, custom
suite create/edit/delete and builtin duplicate. The
editor edits the last user turn and preserves any other
messages; a `custom`-strategy case must be re-strategied
before saving (server rejects it, it has no evaluator).
No Go/JS UI counterpart exists to port — the surface is
new over the G5 API. Guardrails remainders complete;
device batch next.

## Governance V1 TPM/RPH/RPD (2026-12-26)

Go `internal/middleware/ratelimit{,_admission,_tpm,_tokens}.go`
+ `internal/policy/policy.go` @`82f140b` read via GitHub
connector (clone TLS unavailable in Pax VM; no
rust-anything recording executed for this slice —
hand-written against the pinned source text, declared).
decolua/9router JS has no client-key governance surface.
`rateLimitTpm`/`rateLimitRph`/`rateLimitRpd` leave the
501 gap: additive `keys.sqlite3` columns, strict
non-negative parse, list/limits echo, policy-modal save
succeeds (banner updated). Enforcement order:
allowlist -> quota/budget -> TPM -> concurrency -> RPM
-> RPH -> RPD. TPM is Go's continuous-refill token
bucket (cap = limit, refill limit/minute) charged the
prompt estimate (`estimatePromptTokens`: messages/
system/tools/input/contents else prompt, string+key
bytes, 4 per scalar, chars/4, raw-body fallback), settled
against metered input+output with under-estimate-only
correction (surplus never refunded), refunded in full
when a later axis refuses pre-dispatch. RPH/RPD are Go
sliding hour/day windows over one shared stamp list;
admission all-or-nothing under one lock (a refusal burns
no slot/stamp/charge). Denials 429 `rate_limit_exceeded`
with axis Retry-After (bucket deficit / oldest stamp),
lane envelopes as existing governance. Zero/absent =
ungoverned, byte-identical. In-memory counters (restart
resets, as RPM/concurrency). Divergences: RPM stays the
existing fixed UTC-minute window (Go sliding); media
lanes charge TPM 0 (no prompt body; RPH/RPD still
count); no X-RateLimit headers (existing governance
shape kept); plans/global defaults not resolved (V6).
Remaining 501: contextLimit, queueTimeoutMs, plans/
templates, session caps, temp raise (V2-V7).

## Governance V2 contextLimit (2026-12-26)

Go `internal/handlers/chat/key_context_limit.go` +
`capacity_adapter_history.go` + `tool_pairing.go` +
`internal/middleware/ratelimit_tokens.go` @`82f140b`
read via GitHub connector (no rust-anything recording
executed for this slice — hand-written against the
pinned source text, declared). decolua/9router JS has
no client-key governance surface. `contextLimit`
leaves the 501 gap: additive `keys.sqlite3` column,
strict non-negative parse, list/limits echo,
create/policy-modal save succeeds (banner updated).
Ceiling is a total (input + answer): window = smaller
of key ceiling and catalog model window, declared/
model output allowance reserved first (given back
whole when it would leave no input room), input gets
the rest. Over-budget history trims Go's middle-drop:
system/developer preserved, first six older turns
verbatim, trailing non-assistant run preserved, head
turns then drop from the middle end, orphaned tool
results (OpenAI `role:"tool"`, Anthropic
`tool_result`) removed; estimate is Go
`EstimatePromptTokensFromMap` (recognised keys only,
no raw fallback). Still over after trim = 400
`context_limit_exceeded`, Go message verbatim, lane
envelope, no activity row, upstream never dialed.
Every declared output spelling (`max_tokens`,
`max_completion_tokens`, `max_output_tokens`) clamps
to the room left. Order: allowlist -> quota/budget
-> context trim -> TPM -> concurrency -> RPM -> RPH
-> RPD, so TPM charges the trimmed body (Go charges
TPM in middleware before its handler trim; stated
divergence). Zero/absent = ungoverned, original body
forwarded byte-identical. Divergences: combo
requests resolve no single catalog entry, so the key
ceiling alone binds (no member window); media lanes
carry no history array and are not context-trimmed;
plans/global defaults not resolved (V6). Remaining
501: queueTimeoutMs, plans/templates, session caps,
temp raise (V3-V7). Also isolated
`providers_expose_stored_config_without_key` to a
temp data dir with an existing-install marker (it
read the real HOME config; env-dependent).

## Governance V3 queueTimeoutMs (2026-12-26)

Go `internal/middleware/ratelimit.go` +
`ratelimit_admission.go` + `ratelimit_limits.go`
@`82f140b` read from the pinned clone; no
rust-anything recording (timing/state queue, no
recordable pure handler — hand-written, declared).
decolua JS has no client-key governance.
`queueTimeoutMs` leaves the 501 gap: additive column,
strict non-negative parse, list/limits echo, policy
save succeeds, banner updated. Effective wait (Go
`limitsFor`): explicit value wins; else a key-set
concurrency cap defaults to 60s; else no queue
(RPM-only keys refuse immediately, as before).
Admission waits FIFO per key for concurrency/RPM/
RPH/RPD, all-or-nothing under one lock, depth cap
1024 (Go `DefaultMaxQueueDepth`) refusing at once
past it; TPM charged before the queue, never queues,
refunded on timeout/depth/poison. Timeout = 429,
Retry-After queue-seconds+1 (Go `queueRetryAfter`),
code `concurrency_exceeded` when capped else
`rate_limit_exceeded`. Dropped waiter dequeues
(client hangup never granted). Slot: allowlist ->
quota/budget -> context -> TPM -> [queue wait]
concurrency -> RPM -> RPH -> RPD. Ungoverned and
zero-timeout paths byte-identical/immediate.
Divergences: 5ms poll instead of Go grant channel +
window timer (admission instants equivalent within
poll cadence); RPM fixed-minute window as V1, so an
RPM waiter wakes at the minute roll; plans/global
defaults not resolved (V6), so the plan-concurrency
60s branch lands with V6. Remaining 501:
plans/templates, session caps, temp raise (V4-V7).

## Governance V4 temp raise (2026-12-26)

Go `internal/budget/budget.go` `ApplyTempRaise` +
`internal/policy/policy.go` fold +
`internal/handlers/dashboard/apikeys_policy.go` +
`internal/db/dashboard_apikey.go` @`82f140b` read from
the pinned clone; no rust-anything recording (stateful
budget fold, hand-written against pinned source text
and its Go test matrix, declared). decolua JS has no
client-key governance. `tempBudgetIncreaseMicros` +
`tempBudgetExpiry` leave the 501 gap: additive columns,
list/update/budget echo, policy-modal fields added
(raise $ + expiry), save succeeds. Semantics exact Go:
effective period cost ceiling = base `limitMicros` +
raise only while `now < tempBudgetExpiry` (RFC3339,
instant-based, zone offsets equivalent); at/after
expiry, unset, or unparseable stored expiry the base
reverts untouched at read time — no reset job, base
never edited, spend during the raise still counts
after. Re-send replaces wholesale, never stacks;
omitted keeps stored; explicit 0/empty clears.
Validation Go-exact: negative raise 400
`tempBudgetIncreaseMicros: must be zero or a positive
amount`; non-RFC3339 expiry 422 with Go message (bare
duration refused). Raise alone (base 0) arms the
ceiling. Slot: allowlist -> quota/budget (temp-raise
ceiling folded here, the one resolution gate + list
remaining + budget view all read) -> context -> TPM
-> queue/concurrency -> RPM -> RPH -> RPD. Poisoned
activity lock still fail-closed 503 for governed keys;
ungoverned byte-identical. Divergence: saturating add
(Go plain int64 add could wrap at absurd stored
values; ceiling never wraps negative here). Plans/
global defaults not resolved (V6), so a plan base
does not yet receive the raise. Remaining 501:
plans/templates, session caps (V5-V7).

## Governance V5 session caps (2026-12-26)

Go `internal/handlers/chat/session_budget.go` +
`internal/budget/session.go` +
`internal/middleware/ratelimit_quota.go` +
`internal/handlerutil/response.go` (session header
priority) + dashboard policy handler @`82f140b` read
from the pinned clone; no rust-anything recording
(in-memory state gate, hand-written, declared).
decolua JS @`44e0aa4` has no client-key governance.
`maxBudgetPerSession`/`maxIterations`/
`requireSessionID` leave the 501 gap: additive
columns, strict parse (Go 400 messages verbatim:
`maxBudgetPerSession: must be zero or a positive
amount`, `maxIterations: must be zero or a positive
count`), list/update echo, policy-modal session
fields added (spend $ / max calls / require-id,
extracted `ApiKeySessionCaps`), save succeeds.
Semantics exact Go: inert when no cap set;
require-id sessionless = 400 Go message verbatim;
capped sessionless otherwise passes unmeasured;
spend ceiling before iterations (402 never consumes
an iteration); one admitted request = one iteration
(later-axis refusals consumed the turn, combo
failovers one call); counters in-memory keyed
(key, session), restart fresh window, idle >=24h
evict; identity client-declared only (header
priority list, else `metadata.session_id`, else
Claude `metadata.user_id`, existing executor
extractor). Denials Go shapes: 402
`payment_required`/`billing_error` +
`X-Budget-Limit`/`X-Budget-Spent`, 429
`insufficient_quota` + `X-Session-Iteration-*`, Go
messages verbatim, no Retry-After. Settled cost
charges the session counter at record time (Go
`ChargeSession` from `logUsage`; free/unpriced $0
charges nothing). Slot: allowlist -> session caps
-> quota/budget -> context -> TPM -> queue/
concurrency -> RPM -> RPH -> RPD, chat/messages/
responses lanes via `forward_chat`; media lanes
carry no session gate (Go parity). Poisoned limiter
fail-closed 503 for session-capped keys; ungoverned
byte-identical, headers/body uninspected.
Divergences: no priced in-flight estimate hold (Go
`budget_reservation.go` holds one; here settled
counter alone binds, concurrent in-flight turns can
overshoot before settling, sequential loops exact);
session key is key id, not Go raw key (hash-at-rest,
same pair semantics); plans/global defaults not
resolved (V6). Remaining 501: plans/templates
(V6-V7).

## Governance V6 plans (2026-12-26)

Go `internal/db/plans.go` +
`handlers/dashboard/plans.go` + `internal/policy` +
`middleware/ratelimit_limits.go` +
`settings_writes.go` RateLimitDefaults @`82f140b`
read from the pinned clone; no rust-anything
recording (stateful CRUD + resolution, hand-written,
declared; recorded/fuzz none). decolua JS @`44e0aa4`
has no client-key governance. `/api/plans*` leaves
501: list/get/create/partial-update/delete/keys,
Go validation messages, server-minted id, default
plan seeded (monthly/alertPct 80), additive
`planId` column, unknown plan on key write 400
`unknown plan: <id>`, list/update/budget/doctor
read resolved ceilings, Plans page + policy-modal
picker already vendored (banner updated).
Resolution global->plan->key (Go `limitsFor`):
settings `rateLimitEnabled`+`defaultRpm/Tpm/
Concurrency` fill only still-zero axes, plan fills
rpm/tpm/rph/rpd/concurrency/limitMicros/
limitTokens/period/alertPct/hardCutoff, key >0/
non-empty wins, allowlist unions plan+key, temp
raise folds onto resolved (plan) base, plan
concurrency acquires 60s queue default, global-only
concurrency does not; context/queue/session stay
key-only (no plan columns, Go parity). Slot
unchanged: allowlist -> session -> quota/budget ->
context -> TPM -> queue/concurrency -> RPM -> RPH
-> RPD, resolved policy entering at authentication.
Ungoverned/no-plan/global-off byte-identical.
Divergences: plan delete nulls referencing keys
(`keysCleared`) instead of Go 409-refuse (safer,
never dangling); a named plan unreadable/missing
at auth fails closed 503 instead of Go degrade-to-
no-plan; update echo returns stored planId (Go
echoes "" when omitted); plan allowedModels stored
JSON not comma-joined. Remaining 501: templates
(V7).

## Governance V7 key templates (2026-12-27)

Go `internal/db/keytemplates.go` +
`handlers/dashboard/apikeys_keytemplates.go`
@`82f140b` read from the pinned clone; no
rust-anything recording (stateful CRUD, hand-written,
declared; recorded/fuzz none). decolua JS @`44e0aa4`
has no client-key governance. `/api/key-templates*`
leaves the last governance 501: list (ordered
LOWER(name), unreadable rows reported not 500),
create from policy or fromKeyId snapshot (exactly
one source), preview both shapes; Go validation
issues/warnings/ack flow verbatim (409
TEMPLATE_NAME_CONFLICT case-insensitive, 409
ACKNOWLEDGEMENT_REQUIRED, 404 KEY_NOT_FOUND,
structured {error,code,warnings,issues}); policy doc
schemaVersion 1 (rateLimit/tokenQuota/queueTimeoutMs/
budget/contextLimit/expiry none|relative TTL<=10y/
planId/allowedModels), stale planId non-blocking
UNKNOWN_PLAN, expiry snapshot converts fixed date to
relative lifetime with KEY_EXPIRED /
EXPIRY_CONVERTED_TO_RELATIVE /
EXPIRY_NOT_DERIVABLE warnings. Storage additive
`key_templates` table in keys.sqlite3 (Go schema,
unique NOCASE name index), mutations ride the keys
backup. Apply is create-time preset only: key create
`templateId` fills governance fields the body left
unset (explicit body wins), relative expiry stamps
now+ttl, stale plan reads unplanned, unknown template
400 `unknown template: <id>`; template edits never
reach existing keys. Create modal gains a template
picker; policy banner updated. Ungoverned/no-template
byte-identical; corrupt stored policy lists as
unreadable and fails create-apply closed.
Divergences: server-side `templateId` apply (Go
leaves preset application to the client; same preset
semantics); snapshot captures planId (Go snapshot
drops it despite naming it a policy axis). No
governance 501 remains.

## Web format check enabled (2026-12-28)

Harry lead decision: whole dashboard tree oxfmt-formatted
(192 drifted files of 317, recounted W14), `check.fmt: true`
in `web/vite.config.ts`. Formatting + config + docs only,
no behavior change. Cargo fmt was already clean/enforced.

## Web toolchain: vite-plus replaced (2026-12-28)

Harry lead decision: plain Vite 8.4.6 + oxlint 1.99.0
(type-aware, oxlint-tsgolint 7.1.2000) + oxfmt 0.84.0 +
vitest 5.1.2, exact-pinned; `vp`/vite-plus and the
`@voidzero-dev/vite-plus-core` override dropped. Test
imports `vite-plus/test` -> `vitest` (117 files); fmt/lint
config moved to `web/.oxfmtrc.json` / `web/.oxlintrc.json`;
`bun run check` = oxfmt --check + oxlint --type-aware
--deny-warnings + tsc. oxlint typeCheck stays off:
tsgolint cannot use the svelte content mapper and
reports TS2307 on App.svelte (same quirk vp lint had);
tsc (svelte + test configs) covers typechecking. Standalone oxfmt covers `.svelte` too (515 files
checked vs vp's 319): 186 svelte files reformatted,
formatting only. Two test harnesses (pwa, clipboard)
switched to defineProperty/stubGlobal: Node's global
`navigator` is getter-only (Bun allowed assignment).
Evidence: fmt check 515/515, oxlint 0/0, tsc clean,
vitest 117 files / 1368 passed / 16 skipped,
svelte-check 0/0, vite build dist OK. Device-pending:
artifact build + dashboard health leg.

## Warp /64 rotation W1 (2026-12-28)

Harry lead: ship proactive, Zen+Kilo lanes. Snap
criteria W0 device spike (wgcf/wireproxy) -> W1
config/CLI/ledger -> W2 supervisor pinned setup ->
W3 reactive max-2 hops JA4 -> W4 proactive +
dashboard -> W5 device batch. Clean-room:
pi-bansos has no license file (behavior reference only,
no code copied); opencode-infinite is GPL-3.0 (behavior
reference only, earlier MIT note was wrong). W1 landed
local: `warp{enabled:false,proactive:true,
lanes:[zen,kilo],maxHops:2}` normalized fail-safe
(only explicit `enabled:true` enables, unknown
lanes drop, hops clamp 1..=5), CLI
setup/enable/disable/status/rotate with honest
not-implemented errors where the supervisor is
absent, doctor line. No routing change; W0/W2+
pending, device-pending.


## Warp MASQUE W0 spike (2026-12-28)

Harry rules supersede the W1 plan shape: no WireGuard
transport, no Go/TS/external language except website UI,
own Rust port (rust-anything), leanest 429 rotation,
no device batch until smart rotation works locally in
Pax's VM with a real Zen request. Deep analysis (both
Muses, firsthand): pi-bansos (no license file) and
opencode-infinite (GPL-3.0) both delegate WireGuard to
external Go binaries; behavior reference only.

Transport finding: MASQUE L4 CONNECT
(consumer-masque-proxy) is HTTP/3-only at Cloudflare;
HTTP/2 L4 CONNECT is rejected (HTTP 400, pin verified,
cf-warp headers present). So the design is dual:
H3 L4 primary (egress rotates per session, pre-warmed
spare swap, no netstack), H2 CONNECT-IP + smoltcp
netstack fallback for UDP-blocked networks (egress
identity follows the registration interface /64, so
rotation pools pre-registered devices). Rotation
engine: active+spare, burnt-egress UTC-midnight ledger,
duplicate/burnt spare fail-closed, reactive max-hops,
proactive 20 turns/20 min with 45s floor.

W0 spike (`warp spike`, hidden dev CLI, ~2.0k LOC):
own port of the MIT imYangliu/usque-rs subset (NOTICE
attribution). Registration v0a4471 constants as config
data, bootstrap `tunnel_type=wireguard` dummy-key
string only (Harry ruling; no WG transport/code),
PATCH enroll ECDSA P-256 MASQUE, credentials mode 0600
never logged. H3 via quinn+h3+rustls SPKI pin verifier
(quiche/boring cannot link beside wreq btls: both link
boringssl), H2 via btls same pin, SOCKS5h loopback
front, DoH-seeded DNS cache fail-closed for unknown
domains (no host-resolver leak). W1 lanes amended to a
generic per-provider allowlist (Zen+Kilo defaults,
custom slugs opt in). Zen legs use the production
identity headers + gate transform (stream, fingerprint
tools, opencode system prompt); a bare chat body is
429-gated on any IP.

VM proof 2026-12-28 (sandbox UDP denied, so H2
CONNECT-IP leg; egress via sandbox proxy CONNECT to
the endpoint IP, mTLS pin end-to-end): registration +
enrollment OK; rotation self-check 429 -> rotate ->
200; direct Zen chat control HTTP 429 (VM egress
burnt); 10 pooled-registration reconnects all
warp=on, 8-9/10 unique egress (104.28.x pool),
handshake 129-433ms; Zen models 200, Kilo models 200
through tunnel; real Zen chat (big-pickle) hop 0
HTTP 429 -> rotate pooled registration -> HTTP 200
with choices. Smart 429 rotation proven locally.
Counts: cargo test 550/0, clippy pedantic -D warnings
clean, fmt clean, rustdoc -D warnings clean,
suppressions 0. Gaps: H3 L4 leg unproven in VM (UDP
denied; device leg), JA4 capture leg (SOCKS sits
below wreq TLS by construction), Android arm64 build
(no NDK in VM; CI artifact leg), sequential spike
driver (W2 supervisor owns concurrency/pre-warm),
unofficial registration API drift/429 risk. Nothing
routes production traffic yet; W2 next, then device
batch.

## Warp supervisor W2 (2026-12-28)

Warp module moved router-cli -> router-server; supervisor
owns active + pre-warmed spare generations behind
loopback SOCKS5h fronts, concurrent pumps (H3 cloned
request handles; H2 CONNECT-IP actor task owning the
smoltcp interface, per-socket capsule routing by local
port), DoH-through-tunnel on-demand DNS (cached, no host
resolver), endpoint failover (config override, enrolled
v4/v6, known anycast), transport auto/h3/h2, fail-closed
everywhere (warp on + tunnel down = 502, never direct).
Provider transport wired for allowlisted lanes: Zen
(Bun JA4 client + SOCKS below TLS), Kilo, and custom
providers opt-in by slug (SSRF literal classification
kept; domain rebinding via tunnel DoH is a named gap).
Reactive 429 rotation max `maxHops` (default 2) burns
the egress (UTC-midnight ledger) and swaps to a sampled
fresh spare; proactive 20 turns/20 min (45s floor)
checked per request. Registration-API 429 persists a
cooldown; existing credentials always load.

Options (config `warp{}` + CLI flags + settings API,
all fail-safe normalized): proactive/reactive toggles,
lanes, maxHops, proactiveTurns/Minutes,
minRotateSeconds, spareCount, poolSize, sampleAttempts,
sampleEgress, burntLedger, registrationCooldownMinutes,
transport, endpoint, idleMinutes, maxConcurrent.
CLI setup/enable/disable/set/status [--json]/rotate are
real; status/doctor/`GET /api/warp/status` show live
egress IP/country/colo/region/transport/endpoint/
handshake latency/spares/pool/counters/burnt/cooldown
(no secrets); `POST /api/warp/rotate` rotates manually.
Persisted `warp/state.json` + pool credentials mode 0600.
Gaps: H3 device leg, JA4 capture, Android build,
dashboard UI panel (API only), custom-lane DNS-rebinding
judgment. Device-pending; local VM proof in commit.

## Warp dashboard + forced-429 proof W3 (2026-12-28)

Settings dashboard Warp panel: live egress IP/country/
colo/region/transport/endpoint/handshake, spares/pool,
counters (requests/rotations/reactive/proactive/burnt),
cooldown; every W2 option editable (toggles, lanes,
transport, endpoint, numeric bounds) via settings PATCH
(server normalizes/clamps, same shape as CLI `warp set`);
Enable/Disable/Rotate-now/Refresh via the W2 API
(`GET /api/warp/status`, `POST /api/warp/rotate`).
Local VM proof (fresh data dir): warp enable pool 4,
real Zen chat 200 via H2 CONNECT-IP egress US (SEA)
warp=on; forced-429 custom lane (public 429 stub seeded
routable via model-sync cache, lane opt-in) returned 429
after reactive hops with egress rotation + burnt ledger
(counters rotations/reactive/burnt advanced, egress IP
changed); settings PATCH warp disable/maxHops verified
live in status. Secrets absent from serve log, pool/
state/config mode 0600. Gaps: H3 device leg, JA4 capture,
Android build, custom-lane DNS-rebinding judgment.
Device-pending.

## Warp global hop budget W3 HOLD fix (2026-12-28)

Snap HOLD: nested retry layers each reset `maxHops`,
so one request could rotate/burn far beyond the bound
(same-model retry x combo failover x fusion legs x
custom connection walk x media queue). Fix: one
per-request global `WarpHopBudget` (atomic claims,
cloned into parallel fusion legs) created at the
top-level chat/media entry from the warp config
snapshot; every reactive rotation in Zen/Kilo/custom
claims from it. Rotations + burnt egresses per
request <= `maxHops` (default 2). On exhaustion the
429 is terminal verbatim: no same-model retry, no
combo/media failover re-dial. Inactive when
warp/reactive is off, preserving normal retry/
failover semantics. Activity records the terminal
429 as an error row. Device-pending.

## Warp region/location selection (2026-12-28)

Harry: region selection in settings UI + CLI/config,
rotation strength tested per colocation. Added
`warp.region` (`any|apac|asia|europe|north-america|
south-america|oceania|africa|middle-east`, aliases
`asia-pacific|eu|na|sa` heal in normalize) +
`warp.regionStrict`, parity across config, CLI
(`warp enable/set --region --region-strict`),
settings API, dashboard select + strict toggle.
Supervisor classifies the sampled colo into a coarse
region (`apac` = asia + oceania), resamples bounded
by `sampleAttempts` (endpoint order rotates) for a
colo in region; strict mismatch fails closed,
non-strict accepts best effort with honest status
(`coloRegion`, `preferredRegion`, `regionMatch`).
Cloudflare anycast limit, proven in Pax VM (H2
fallback, UDP denied): egress colo follows client
location, all samples landed US colos, so
apac/asia/europe/south-america preferences were
unmet best-effort and only north-america matched.
On Harry's device (APAC) apac/asia should match
naturally; strict mode proves it fail-closed.
Rotation strength, 5 rotations/region, real Zen
chat each: asia 5/5 200, europe 5/5, north-america
4/5, apac 3/5, south-america 0/5 (late-run egress
pool exhaustion: repeated 104.28.x IPs, burnt
ledger + duplicate sampling exhausted, 429/502).
Device-pending.

## Warp rotation strength (2026-12-28)

Pool-exhaustion fix: default pool 4→8 (5+ rotations +
spare + duplicate/burnt headroom; registration cost is
setup-only), spares 1→2 (max 5, parallel async prewarm,
TTL drop, probe-reject duplicate/burnt), sample
attempts 4→8 with rotation budget at least one build
per pool slot, recent-egress ring (16) avoidance with
tier-2 unburnt fallback, burnt expiry option
`warp.burntMinutes` default 60 (5..=1440, config/CLI/
UI/status) instead of UTC midnight, pool replenish
(fresh registration beyond pool, cap 16, cooldown
honored) when sampling exhausts, initial-egress
probe-reject, endpoint diversity (8 anycast endpoints,
order rotates by slot, H2 failover bounded to 4),
region resampling capped (4 build / 1 rotate) so
budgets cannot multiply into minute-long rotates.
Continental + subregional taxonomy worldwide
(447 colos): continents apac/america/europe/africa/
middle-east, subregions southeast/east/south/central
asia, western/central/northern/southern/eastern
europe, north/central/south america, caribbean,
north/west/east/southern africa, oceania; `auto` =
nearest with APAC priority; south-america anycast
fallback reports Americas reason in status
(`regionReason`, `coloContinent`, `coloSubregion`,
spares/burnt/recent depth). Endpoint decides colo:
anycast follows client location, preference is
sampling + honest status, strict fails closed.
Local probe (VM, H2 fallback UDP denied, APAC first
sequentially, 5 rotations/region, real Zen each):
apac/asia/europe/america each 5/5 unique egress IPs
(20/20 unique), america coloMatch 5/5, others 0/5
(US colos, anycast limit); Zen returned 429
FreeUsageLimit on 17/20 and 502 connect on 3/20 —
quota now binds identity/shared 104.28 pool, not
rotation (earlier same-day runs: asia/europe 5/5 200).
Africa/middle-east legs not run (pattern established,
anycast NA). Device-pending: H3 + APAC colo match.

## Warp Zen identity-per-egress + connect retry (2026-12-28)

Retest diagnosis: 20/20 unique egress but Zen 429 on
17/20 — the warp hop loop reused the SAME Zen session
identity on every fresh egress (headers cloned per
hop; proactive/manual rotation never re-minted), and
Zen quota keys on session identity as well as IP.
Fix: identity binds to a warp egress epoch (48-bit
salted hash of rotation counter + sampled egress +
pool slot, persisted as `egressEpoch` in
`zen-identity.json`, never logged raw). First warp
request / proactive / manual rotation mints fresh
session+project+parent before dialing; every reactive
429 hop and connect-failure hop burns the previous
hop's session (caller-supplied included) and mints
fresh for the new epoch, plan `prompt_cache_key`
rebuilt per hop. Caller session semantics preserved
on hop 0; rotation kill switch still wins; Bun JA4
unchanged; Kilo/custom lanes never see Zen identity.
Connect/SOCKS 502s (first-send, mid-rotation, Kilo
send/body, egress ensure) now rotate to a fresh
egress within the same global `maxHops` budget
(no burnt-ledger entry — not quota) instead of
surfacing 502 immediately. No Kilo fallback (Harry:
user option later, not yet). Force /64 reset:
`warp.forceRegistration` (default off, config/CLI
`--force-registration`/UI toggle/status) makes every
rotation register a brand-new Warp device (free slot
replenish, else recycle non-active slot; spares
dropped) since CONNECT-IP egress follows the
registration /64; one-shot CLI `warp rotate --fresh`
and API `POST /api/warp/rotate?fresh=1` + UI button.
Registration cooldown checked before discarding any
credential, fail-closed with old egress kept;
duplicate/burnt sample retries one more fresh
registration then fails closed. Device-pending.
Local proof (VM, H2 fallback UDP denied, fresh data
dir, region apac non-strict — US colos, anycast
limit honest): baseline Zen 200 after 1 reactive
egress+identity hop; 5 one-shot fresh rotations
4/5 Zen 200 (one fresh /64 429'd through 3 pooled
hops); then `forceRegistration` on, 5 rotations
5/5 unique egress (104.28.192.247 EWR,
104.28.196.75 EWR, 104.28.195.105 ORD,
104.28.208.214 IAD, 104.28.224.252 DEN) each
followed by real Zen `big-pickle` 200 straight.
Identity minted per epoch in logs (epoch hash only,
no session ids), files mode 0600.

## Warp registration trust roots Android fix (2026-12-28)

Device batch at d938b97: registration POST to
api.cloudflareclient.com failed CERTIFICATE_VERIFY_FAILED
on Termux/Android, pool never built, all warp legs
fail-closed 502. Root cause: register/enroll (and the
spike probe legs) built an explicit wreq CertStore from
OpenSSL default paths only, overriding wreq's bundled
webpki roots; Android/Termux default paths hold no CA
bundle, so the store was empty. Fix: shared
`register::trust_store()` = bundled Mozilla roots
(webpki-root-certs 1.0.12, latest, already wreq's own
transitive root set) plus system default paths
(SSL_CERT_FILE/DIR still honored for VM egress proxies;
bundled-only fallback if default paths error). MASQUE
endpoint SPKI pin unchanged and independent of this
store. Other wreq clients never set an explicit store,
so they already used bundled roots. Device retest
pending.

## Warp partial pool + sample retry (2026-12-28)

Device batch at f1d9900: registration 429 at pool
6/8, persisted cooldown, enable/rotate all-or-nothing
failed despite 6 usable registrations; H3 trace
sample Connection reset by peer failed the build on
first attempt. Fix: fresh registrations paced ~2s in
setup; partial pool >= min viable (3) usable, rest
fills later; initial/rotation/prewarm sample
registered slots only (no API call); cooldown gates
only fresh registrations beyond the pool —
force-fresh under cooldown (or fresh 429/sample
failure) falls back to pooled rotation, honest warn;
egress-sample/connect failures retry fresh session +
next endpoint (3 attempts, transport+endpoint in
error), auto transport retry drops to H2 CONNECT-IP
(status honest), forced h3/h2 never switches.
Generation build split to warp/build.rs (file bound).
Local proof: fresh dir pool8 paced registered 8/8 no
429, egress IAD h2 fallback, Zen 200, fresh rotate
200, Zen 200, rotate 200 (pool 11), modes 600.
Device retest pending (H3 reset path).

## Warp APAC weak-spot strengthening (2026-12-28)

Sequential region retest: Zen 18/20, APAC 3/5 —
duplicate/burnt fresh-registration samples failed
closed 502 after 2 attempts, and quota 429 went
terminal after the default 2 hops. Fix: fresh
rotation rejects duplicate/burnt/recent egress and
retries another fresh registration up to 4 attempts
(sampleAttempts-clamped), then pooled rotation
fallback (fail-closed only if pooled cannot move);
reactive rotate failure claims another hop from the
same per-request global budget and retries another
fresh/pooled rotation (burn once, identity minted
per accepted hop); ensure-active rotate failure
likewise retries within budget; rotation exhaustion
on quota surfaces upstream 429 verbatim terminal
(Zen/Kilo/custom) instead of synthetic 502.
maxHops default 4, clamp 1..=8, CLI/settings/status
parity. Local APAC 5-rotation retest blocked in VM:
registration succeeded but MASQUE H2 endpoint TLS
pin rejected the sandbox egress MITM
(CERTIFICATE_VERIFY_FAILED, pin correct); device
retest pending.

## Warp H3 CONNECT authority fix (2026-12-28)

Device FAIL at `d07fca1`: partial pool 6/8 usable
(good), then H3 egress sample reset by peer on
attempt 4 endpoint 162.159.197.1 and rotation 3
endpoint 162.159.199.1 (Zen 502) — endpoint rotation
was working, every endpoint reset. Root cause:
MASQUE L4 CONNECT `:authority` carried the DNS
hostname (www.cloudflare.com / opencode.ai);
Cloudflare resets hostname-authority CONNECT
streams. DoH CONNECT to 1.1.1.1 (IP authority)
succeeded in the same run, proving the tunnel.
Fix: authority always resolved IP:port (DNS via
DoH in SOCKS front, TLS SNI end-to-end), trace
fallback to 1.1.1.1 IP-literal trace, QUIC
keep-alive 15s / idle 120s / 256 bidi streams,
per-attempt sample warn diagnostics. H3 proof owed
on device via small probe batch (enable+trace+Zen);
VM UDP denied, unit test pins authority shape.

## Warp server supervisor reload (2026-12-28)

Device H3 probe at `4d24d3b` PASS11 FAIL5: CLI
enable H3 egress 104.28.219.244 ID (SIN) PASS
(authority fix proven), but server status
running=false active=null pool=4 and Zen 429 with
no visible hop. Root: CLI generation lives in the
CLI process and dies on exit; server supervisor
never built until a lane request, status only
reported. Fix: status ensure-active (uncounted)
when enabled, persisted state re-read when no
generation live, config-shape fingerprint drops
stale generations on CLI/settings change,
lastError surfaced. Reactive hop path unchanged
(global budget, fresh identity per hop); with
active built at status, Zen 429 hops from a known
egress. Small probe updated: status egress leg +
serve log tail.

## Warp SIN egress diversity (2026-12-29)

Device probe at `12b6974` PASS16 FAIL2: H3 status
running, egress 104.28.251.244 ID (SIN)
regionMatch=true, but Zen 429 after 3 hops/115s.
L4 v4 egress at SIN is a tiny shared NAT pool
(104.28.219.244/245 + 251.244/245 only, all
quota-burnt); credentials endpoint always first
meant every generation hit the same MASQUE server;
30s trace x primary+fallback x attempts x hops
multiplied latency. Fix: DoH AAAA-first targets
(v6 egress follows per-registration /64, pi-bansos
IPv6-pin lesson; A fallback), endpoint list rotated
by pool slot, 10s trace budget + 6s trace client +
8s CONNECT response, rotation seen-set early break
(3 repeats = pool exhausted), fresh-registration
2s pacing, burnt/recent keyed by v6 /64. Small
probe gains status-egress-ipv6 leg. Device retest
owed; VM UDP/MITM blocks local H3 proof.

## Warp colo quota escape (2026-12-29)

Device probe at `f6d186a` PASS17 FAIL2, 28s: v6
egress unique (2a09:bac1/bac5 SIN, regionMatch)
yet Zen quota-429 across 4 hops incl. fresh /64 —
quota keys warp egress reputation at colo level,
not /64; identity minted per epoch (audit: same
code/identity shape got Zen 200 from US egress in
VM, so geography/reputation, not identity). Also
162.159.197.1 QUIC-connects but CONNECT trace
resets; order rotation re-picked it every retry.
Fix: reactive burn records colo; escape flips
transport H3<->H2 CONNECT-IP + relaxes region
(anycast endpoint geography cannot steer colo —
all endpoints land SIN from ID), v6 anycast
endpoints 2606:4700:103::1/2 + 188.114.97.1,
sample-reset endpoint exclusion, trace v6-literal
fallback. Probe gains america region-escape leg.
Device retest owed.

## Warp H2 credential endpoint (2026-12-29)

Device probe at `f2d1731` PASS18 FAIL5: H3 SIN
v6 + colo burn worked, but quota-escape/auto H2
wandered anycast candidates and every endpoint
except enrolled credential 162.159.198.2 failed
CERTIFICATE_VERIFY_FAILED — SPKI pin scope is the
enrollment endpoint, not the anycast set. Fix: H2
CONNECT-IP candidates restricted to the credential
endpoint (sample + auto fallback, excluded = fail
closed, two retries same endpoint); H3 keeps full
anycast diversity + slot rotation; quota escape
flips transport on the same active endpoint
(H2 restriction wins if that was not enrolled).
Probe america leg now forced H2 + transport leg.
Device retest owed.

## Warp prefix quota escape (2026-12-29)

Device APAC 5-rotation probe PASS36 FAIL10: unique
SIN v6 /64s (bac1+bac5 prefixes), regionMatch 5/5,
Zen 429 5/5 — quota broader than /64+identity.
Fix (lean, no Zen models probe: listing does not
signal chat quota): reactive burn records /64 +
/32 prefix + colo; burnt expiry hash-spread
75-125% of burntMinutes capped at UTC midnight
(quota day reset); fresh candidate admission
rejects burnt prefix / same prefix as current and
registers again; pooled candidate same-prefix is
soft-bad fallback tier only. Device retest owed.

## Warp identity per rotation audit (2026-12-29)

Device APAC probe PASS39 FAIL8, Zen 1/5: manual
fresh rotations unique SIN egress + regionMatch, and
identity DID mint per epoch for the probe (no caller
session: epoch = rotations+egress+slot hash, bind
mints session/project/parent; reactive hops mint via
rotate_for_egress). Gap: caller-supplied session
skipped epoch bind entirely, so real OpenCode clients
kept the quota-burnt session/project across manual
rotations. Fix: bind always on warp lane; epoch
change burns caller session too (settle strips it,
minted identity rides same-epoch requests); reactive
hop mint unchanged. Zen 1/5 itself is egress/colo
quota, not session reuse. Device retest owed.
## Warp country rotation loop (2026-12-29)

Harry: region/country rotation ID->SG->MY->loop.
`warp.countries` ISO alpha-2 list (config array or
comma string, CLI `warp enable/set --countries
ID,SG,MY`, settings API + dashboard panel parity;
empty = off). Manual/proactive/reactive rotations
advance the preferred country to the next in the
list, looping back (connect-retry does not consume
a step); reactive burn burns the ATTEMPTED loop
country (device PASS46 FAIL16 Zen0/6: burning the
always-ID SIN trace country oscillated SG<->MY and
skipped ID forever), burnt countries skipped (all
burnt still loops, never bricks). Loop position
persists; status reports currentCountry/nextCountry
+ preferredCountry/countryMatch/countryReason/
coloCountry, bestColo/bestRegion (probed non-burnt
APAC first) and quotaResetUnix (next UTC midnight,
free-usage reset). Country match = trace country
only (SIN colo egress geolocates ID: SG target is
unmet, not matched via colo — country did not move
egress off the same SIN pool on device). maxHops
default 3, hard max 5. Burnt-colo starvation widens
the endpoint scan to 6 samples, excluding sampled
burnt endpoints, preferring probed non-burnt APAC
colos, honest fallback when only SIN answers.
Admission: build resampling + pooled soft-tier
prefer target country (country-only misses capped,
fresh re-registration never for country alone);
strict (`regionStrict`) fails closed. Spares prewarm for the
next country. Endpoint probe cache (endpoint->colo,
persisted, status `endpointProbes`) orders anycast
scan candidates: probed target-country colo, probed
non-burnt colo (non-SIN escape), unknown, probed
burnt colo last; alternate-port 8443 candidates tail
the scan list. Honest limit (Harry): same Cloudflare
egress pool as opencode-infinite/pi-bansos/opencode
references, so country preference is sampling +
honest status only — anycast follows client location
and may keep serving SIN; quota result may match the
references. Device probe: 2 cycles (6 rotations),
preferred-country cycle + Zen after each.

## OAuth O1 core (2026-12-29)

Harry next unit OAuth; Snap split O0 audit / O1 core /
O2 Kiro+Gemini / O3 rest. Hand-written against Go pin
`82f140b` (`handlers/oauth/{pkce,redirect,callback,
oauth}.go`) + JS pin `44e0aa4` UI shapes (no
rust-anything recording: network/token handlers,
declared here). Audit table (UI endpoint templates in
`web/src/api/endpoints/oauth.ts`, machine-counted 52):

| Surface | Count | Disposition | Core proof |
|---|---:|---|---|
| `pkce/authorize` + `pkce/exchange` | 2 | real: claude/codex/xai/gitlab S256; chatgpt SIWC named 501 | authorize matrix (all 4 + gitlab guard), exchange matrix, RFC 7636 vector |
| `callback-result` (+ `/callback` record) | 1 | real: 5min TTL, 64 entries, 4096 cap, pop-once | relay TTL/take-once/eviction/oversize tests + serve smoke |
| `{provider}/import` | 1 | real generic (slug-validated); kiro/cursor special imports shadowed 501 | sealed/masked store test + serve smoke |
| every other UI template (device, freebuff, free-pi, antigravity, cline, authcode, trae/windsurf/zed, lease, kiro, cursor, kimchi, gitlab PAT, iflow, mimo, commandcode, codex/chatgpt proxies, auto-imports) | 48 | named 501, never bare 404 | route catch-all + serve smoke 501 legs |

Tokens vault-sealed in `oauth_connections`
(providers.sqlite3, 0600), masked rows merged into
`/api/connections` (name token-mask, expiry derived),
stable per-account id when the id_token names an email
so re-exchange replaces the row and keeps a stored
refresh token when omitted. Security strongest:
redirect override http(s) authority-only (no
userinfo/fragment), forwarded host/proto trusted only
from loopback proxies, gitlab base https-public or
http-loopback with userinfo/query/fragment refused,
metadata/private refused incl. DNS-answer recheck on
custom bases (TOCTOU bound as providers), token
exchange no-redirect/no-proxy, 64KiB response cap,
bounded error shaping, field length caps. Named
remainders: chatgpt SIWC + codex/chatgpt loopback
proxies, xAI OIDC discovery (static fallback is Go's
own), gitlab/claude userinfo/email (no-email
re-exchange keys the access token), codex account-id
validation, refresh/usage/routing wiring for OAuth
connections (stored, not yet routed), O2 Kiro/Gemini,
O3 rest. Device probe owed: authorize shapes,
import+connections masked, callback relay pop-once,
501 legs, secrets absent.

## Google API + TokenHarbor built-in providers (2026-12-29)

Harry: add google api + tokenharbor first while Snap
deep-dives Kiro/Antigravity. Hand-written registry
(`providers/builtin.rs`, no rust-anything recording:
provider HTTP surfaces, declared here) verified on
official docs 2026-12-29: Google Gemini API
OpenAI-compatibility base
`generativelanguage.googleapis.com/v1beta/openai`
(Bearer Gemini key, `/models`, `/chat/completions`
streaming); TokenHarbor `tokenharbor.ai/v1` (Bearer
`thk_live_…`, keyed `/models`, `:free` ids). Each
materializes as an internal openai-compatible node
(prefix = catalog id `gemini`/`tokenharbor`, both
reserved; `google` spelling accepted) on first
connection create, reusing custom-node CRUD, vault
sealing, masked rows (provider = catalog id),
connection-key model sync, catalog (`{prefix}/{bare}`,
Google `models/` id prefix stripped), chat routing
with cooldown/failover, export. Catalog gains an
API Key section; no suggested-models fetcher (both
listings need the key). Operator may repoint the
node base_url; prefix locked; node delete resets.
Named remainders: real-key exchange unproven (stub
only), native Gemini `generateContent` surface,
TokenHarbor Anthropic surface + free-tier limits
unverified, usage/quota endpoints, other catalog
apikey providers still named-gap on connection
create. Device probe owed. Icon fix 2026-12-29
(Harry): no artwork shipped for either id, tiles
fell back to initials after a 404; own-drawn
`web/public/providers/gemini.svg` +
`tokenharbor.svg` added (png→svg sibling route
serves them). Device PASS=22 FAIL=0 at 2d56202
for the provider slice; icon render pending.
Sync fix 2026-12-29 (Harry: free showed 4-5, truth
2): hand-written, no rust-anything recording.
`POST /api/models/sync?provider=..&free=1|0` (absent
keeps stored mode); free = `:free` suffix, `isFree`,
or zero prompt+completion pricing in the listing;
mode persists in provider-models.json so auto-sync
cannot resurrect paid ids; UI renders the synced
list for gemini/tokenharbor (static pre-first-sync
only), menu shows both sync options, list reloads
in place; generic parser records paid from listing
evidence. Gaps: device render/sync pending; caps
endpoint still lane-only (UI free flag from synced
rows); other apikey catalog providers unchanged. Addenda
2026-12-29 (Harry): Gemini page gets both sync
options too (was static-list/free-chip only);
playground GET /api/keys ~11ms loop root-caused to
effect guarding on keys.length (empty list retrigger)
— loaded-flag fix in Playground/JailbreakPlayground/
JailbreakTester + source regression test; model test
verdict dropped reply content and empty-content
counted ok (playground rendered fine) — verdict now
carries bounded content, empty content is a named
failure, UI shows the reply.

## Warp settings UI reachability fix (2026-12-29)

Harry: "Why in this build not found the settings?"
Root cause: WarpPanel (W3) was embedded only in
`features/settings/SettingsView.svelte`, which nothing
imports — App's settings tab renders
`ProfileSettingsView`. Warp UI was unreachable since
W3; API/CLI/device probes were unaffected and missed
it. Fix: `profile/WarpCard.svelte` wraps WarpPanel in
the profile card pattern (self-saving, save-hint
opt-out), rendered by ProfileSettingsView; import-
chain regression test added. SettingsView and its
other panels (ModelHealth, SystemStatus) remain
unimported legacy — not deleted in this slice;
`settingsBackupButtons.test.ts` and
`requireApiKeyCheckboxLabel.test.ts` read that dead
file and can pass without proving shipped UI.
Remainder: real-browser render + enabled-warp status
in sandbox (ensure-active tunnel dial) unproven
locally; device check owed.

## Warp force-reset retry fix (2026-12-29)

Harry device: force reset failed — quinn sendmsg
EIO to 162.159.197.1:443, H3 sample attempt 1
trace/DoH reset, H2 CONNECT-IP 162.159.198.2
attempt 2 same reset, gave up. Root in code:
rotation sample budget was 2 attempts and auto
sequencing dropped to H2 on attempt 2, so H3
endpoint diversity was never retried after a
data-path reset (handshake had succeeded, so
connect failover never engaged); excluded
endpoints could also resurrect when the usable
list emptied; fresh-registration build error went
straight to pooled fallback. Fix (hand-written,
declared): auto attempts are H3-diversity
(`auto-h3`, UDP-blocked memory kept) with reset
endpoints excluded for the build, H2 pin endpoint
final attempt only; budgets rotation 4 / initial
5 (extra attempts consumed only on sample
failure); fresh build failure re-registers on
another slot bounded by sampleAttempts clamp
2..4 with 2s pacing, 429/cooldown pooled fallback
unchanged. H2 pin rule, region/country honesty,
maxHops unchanged. Device retest owed.

## OAuth O2 Kiro (2026-12-29)

Harry queue: Kiro first, then Antigravity/Qoder/ZCode.
Hand-written clean-room (no rust-anything recording:
network/token handlers, declared here). Verified
firsthand 2026-12-29: decolua/9router LICENSE MIT +
registry/oauth/models/usage/executor files (device
Builder ID/IdC via AWS SSO OIDC register/device/token,
desktop social Google/GitHub PKCE + refreshToken,
ListAvailableProfiles/Models, getUsageLimits,
generateAssistantResponse eventstream on
runtime/codewhisperer/q hosts, registry deprecated +
RISK_NOTICE); diegosouzapw/OmniRoute MIT docs (free
50 credits/month, per-connection OIDC registration,
API-key auth, profileArn resolution); CLIProxyAPI MIT
(Kiro mainly Plus/forks, ranked third). Kiro product
proprietary AWS; no vendor code/secrets/binaries.
Free tier (kiro.dev pricing): 50 credits/month, Auto
1.0x, Sonnet 4.5 1.3x, Haiku 4.5 0.4x, DeepSeek 3.2
0.25x, GLM-5 0.5x, Qwen3 Coder Next 0.05x, MiniMax;
live `rateMultiplier` authoritative, paid flag =
not-free-plan model.

Shipped: catalog Free entry (kr prefix, RISK_NOTICE),
default-off (no connection = no models/routing),
dashboard ToS ack checkbox + backend `tosAck` gate on
connect calls, device start/poll (client secret
server-side session only), social authorize/exchange,
refresh-token import (aorAAAAAG validated by refresh),
API-key connect (validated via ListAvailableModels),
tokens + provider data (authMethod/region/profileArn/
OIDC client) vault-sealed in oauth_connections
(migration columns), masked rows with non-secret
providerSpecificData, refresh wired (OIDC or desktop,
expiry + 401 retry, rotated tokens persisted), model
sync all/free (ListAvailableModels, mode persists),
kr/{bare} catalog + chat streaming/non-streaming via
eventstream translation (CRC-checked frames, reasoning,
tool calls, metering credits, metadata-only = named
empty error), endpoint failover runtime→codewhisperer→q,
usage route (getUsageLimits credits/limit/reset/plan),
own-drawn kiro.svg icon. Same slice (Harry UI):
builtin internal nodes (gemini/tokenharbor prefix)
excluded from Custom Providers grid, category section
only, regression test.

Named remainders: auto-import + CLIProxy JSON import
(named 501), external-IdP import, CreateResponse
fallback, thinking/agentic variants strip to base
(no additionalModelRequestFields schema verified),
real-account exchange unproven (stub smoke only),
usage UI quota card wired 2026-12-30 (see below).

## Warp region picker removed + burnt ledger (2026-12-29)

Harry: region/country picker never moved egress off
SIN (anycast follows client location) — "just remove
the options in UI/CLI then". Removed: WarpPanel
region select, country-loop input, strict-region
toggle; CLI `warp set/setup/enable --region/
--region-strict/--countries`. Config fields still
parsed/stored for compat (payload preserves stored
values), status still shows actual colo/region/
best-region/quota-reset honestly, rotation logic
unchanged. Gap: region control removed, anycast
nearest only.

Harry: burnt 429 egress like pi-bansos ledger with
countdown. Status `burnt[]` now bounded (64,
soonest expiry first) entries {key, kind
egress/prefix/colo/country, value, burntAtUnix,
expiresUnix, expiresInSeconds} reusing existing
burnt map + expiry jitter/UTC cap; `burntAt`
persisted alongside (absent on old state files).
WarpPanel lists entries with per-second ticking
countdown; CLI `warp status` prints burnt lines.
No secrets.

## OAuth O3 Antigravity + Auth recategorize (2026-12-29)

Harry queue: Antigravity after Kiro; "recategorize
providers, kiro should not in free providers, but auth
(non-apikey) like omniroute/original 9router".
Categories now Free / API Key / Auth (OAuth): Kiro +
Antigravity under Auth Providers (category `oauth`),
Free section keyless lanes only; catalog regression
test asserts placement. Hand-written clean-room (no
rust-anything recording: network/token handlers,
declared). Verified firsthand 2026-12-29:
decolua/9router MIT (issues/PRs: daily-cloudcode-pa
v1internal loadCodeAssist/onboardUser free-tier,
fetchAvailableModels, retrieveUserQuotaSummary weekly
+ 5h on daily host, streamGenerateContent?alt=sse,
IDE/hub UA gates roster, Claude/Gemini/GPT-OSS);
diegosouzapw/OmniRoute MIT (wire envelope, endpoint
order); router-for-me/CLIProxyAPI MIT (OAuth PKCE
loopback 51121, scopes cloud-platform/userinfo/cclog/
experimentsandconfigs, daily-first host failover,
response.candidates unwrap). Antigravity proprietary
Google; embedded consumer OAuth secret NOT copied —
operator supplies client pair (ANTIGRAVITY_CLIENT_ID/
SECRET env or import payload), vault-sealed; authorize
501 named when unconfigured. OAuth-deprecated/ToS
risk: default-off, ack gate (authorize ack=1, exchange/
import tosAck 403), RISK_NOTICE catalog banner.

Shipped: authorize PKCE + exchange, refresh-token
import (validated by refresh), tokens + client pair/
project/tier vault-sealed masked, refresh wired
(expiry + 401 retry), loadCodeAssist project/tier +
onboardUser free-tier best effort, sync all/free
(fetchAvailableModels; free = Flash/GPT-OSS roster),
ag/{bare} catalog default-off, chat stream/non-stream
CCA envelope translation (tools, thought parts),
daily->prod failover, usage route
(retrieveUserQuotaSummary groups/buckets; free-tier
403 named, never 0%), own-drawn antigravity.svg.

Named remainders: real-account exchange unproven
(stub smoke only, operator client required), agy-acp
variant, image generation, thoughtSignature replay,
usage UI quota card wired 2026-12-30 (see below).

## Kiro social portal + Warp status non-blocking (2026-12-29)

Harry device: Kiro Google login stuck not redirected;
Settings warp status stuck checking, settings hidden,
quinn sendmsg EIO 162.159.198.1:443. Root causes:
(1) social redirect_uri was desktop `kiro://` custom
scheme — no handler on mobile Chrome, code never
surfaces. OmniRoute/cockpit parity: portal flow
app.kiro.dev/signin (state/PKCE/redirect_from=KiroIDE/
login_option) returning to allowlisted
localhost:3128/oauth/callback; full URL visible/
copyable for paste-back even with nothing listening,
verifier server-side keyed by state (10min), legacy
kiro:// paste still accepted. (2) /api/warp/status
awaited ensure-active tunnel dial inline; reset
endpoint retries blocked it and WarpPanel gated all
settings on status. Status now answers cached/
persisted immediately, ensure-active background
single-flight, `building` + lastError surfaced, panel
renders settings with defaults immediately and polls
while building. EIO/reset endpoints already excluded
per build (never resurrected).

## Kiro callback page + paste exchange (2026-12-30)

Harry device: localhost:3128 not reached and pasted callback
URL hit the generic unsupported error. Dashboard now serves
GET /oauth/callback (record + same-origin social exchange,
copyable full URL fallback); generic manual paste accepts the
full portal callback URL (code/state/login_option) and
exchanges. Provider order Free / API Key / OAuth. Hand-written
fix, OmniRoute portal parity; real-account exchange still
device-pending.

## Kiro social device + Antigravity embedded client (2026-12-30)

Harry device: portal callback unreachable (nothing on
3128), paste exchange failed. Firsthand OmniRoute (MIT)
check: current social flow is *device* flow, not portal
— POST prod.us-east-1.auth.desktop.kiro.dev
/oauth/device/authorization {clientId:"kiro-cli",
loginProvider:Google|Github}, poll /oauth/device/poll
{deviceCode, clientId}; pending via error/status
authorization_pending|slow_down. Legacy desktop PKCE
exchange redirect_uri is kiro://kiro.kiroAgent/
authenticate-success (Cognito whitelist), so portal
localhost redirect_uri exchange shape was wrong.
Ours now: device flow primary (auto-poll UI, user code),
temporary 127.0.0.1:3128 listener (single callback,
10m TTL, port-in-use named) capturing portal callback,
paste-back fallback; upstream status/error surfaced
bounded, never tokens. Antigravity: embedded
installed-app client pair default (OmniRoute MIT masked
bytes, public native-app credentials), dialog/env
override, default-off ToS ack unchanged; risk: vendor
rotation/revocation breaks one-click until updated.
Real-account exchange device-pending.

## Connection usage quota wiring (2026-12-30)

Harry device: Kiro works, agent replies, but
`GET /api/usage/kiro-<id>` 404 — the quota card route
only knew synthetic opencode/kilocode. Route now looks
up the connection's provider (no token open) and
dispatches kiro/antigravity to usage_for(id) — that
exact connection's credentials, provider mismatch
named error — answering quota-card `{plan, quotas}`:
Kiro credits {used,total,remaining,
remainingPercentage,resetAt RFC3339 from epoch},
Antigravity gemini/claude_gpt/argon session+weekly
rows from remainingFraction (percent used/total,
resetAt, window); free-tier 403 = empty quotas +
message, never 0%. `/api/oauth/{kiro,antigravity}/usage`
keep their fields plus quotas/plan. Unknown id 404,
synthetic fallback unchanged, upstream failure 502
named. Device retest owed.

Kiro sync-all follow-up (Harry device): same free list
after sync-all. Backend audit: mode persists
(freeOnly), ListAvailableModels live, UI reloads in
place, paid rows parse (opus paid=true) — upstream
listing is plan-scoped, free plan returns only
free-plan models. Fix is visibility: catalogState
now includes kiro/antigravity lane views,
/api/providers/{kiro,antigravity}/models carries
sync {synced,freeOnly,lastSyncedAt,modelCount,
planLimited,lastError} (planLimited = synced
sync-all with only free rows), model card shows
last-synced/mode/count + plan-limited note, sync
alert repeats it. Antigravity provider-models
branch was missing, added.

Antigravity grant follow-up (Harry device 400):
OmniRoute parity shape is loopback
http://localhost:PORT/callback + PKCE S256 +
exchange code/code_verifier/redirect_uri exact.
Bugs ours: verifier 40 chars (RFC7636 min 43),
manual paste ignored callback state (pending match
by ''), session-miss exchanged verifier-less.
Fixed: 64-char verifier/state, state parsed from
paste + handoff carries state, session-miss named
restart error, token grant surfaces bounded Google
error/error_description. Device retest owed.

## Quota tracker + per-connection OAuth sync (2026-12-30)

Harry device: usage API 200, no quota tracker shown;
2 Kiro keys (paid+free) forced free/plan-limited;
`/api/models/caps` 404; Antigravity listing no models.
Root causes: quota tab unsupported/unimported (vendored
QuotaTrackerView), providers/client eligible list
synthetic-only, sync/chat used first active connection
only, caps lane list Zen/Kilo only, Antigravity parse
models-map only with possibly-empty project. Fix:
tab+view wired with reachability test, OAuth rows in
eligible list, per-connection sync state
(`kiro:<id>`/`antigravity:<id>`, cache-persisted) with
union aggregate and owner routing, caps for
kiro/antigravity/gemini/tokenharbor, Antigravity
selector-group parse + project re-resolve + named
empty-listing shape. Hand-written against OmniRoute
(MIT) discovery behavior; device confirmation pending.

## omp discovery (2026-12-30)

Harry: 9router-rs providers not showing in oh-my-pi.
omp (can1357/oh-my-pi, MIT) does not auto-discover
custom endpoints: `~/.omp/agent/models.yml` needs
`discovery.type: openai-models-list` (or `proxy`),
provider `api`, `baseUrl` ending `/v1`, and
`authHeader: true` or the key never reaches discovery
(401 = empty catalog, cached). `/v1/models` already
published every connected provider (catalog snapshot:
lanes, custom nodes, Kiro kr/, Antigravity ag/, combos)
with id/owned_by/context_length; rows now also carry
name/display_name, created, supported_endpoint_types
(openai+anthropic, for proxy discovery), reasoning +
supported_reasoning_levels, architecture modalities,
limits pair, top_provider cap. Snippet + traps in
docs/OMP.md. Device confirmation pending.

## Antigravity project auto-recovery (2026-12-30)

Harry device: sync "antigravity project unresolved
(loadCodeAssist); reconnect Antigravity" although chat
had worked (empty stored project is tolerated by
streamGenerateContent, not by fetchAvailableModels).
Root: resolve only onboarded when tier was empty (not
project), discarded the onboardUser response, never
polled `done`, never re-queried loadCodeAssist, parsed
only a top-level project string, swallowed upstream
errors, and never persisted a re-resolved project.
Fix vs OmniRoute/CLIProxyAPI (MIT) firsthand:
loadCodeAssist prod-host first, project paths
cloudaicompanionProject/projectId/project (string or
{id}, nested onboard response), tier paid>current>
default-allowed, onboardUser daily-first on missing
project with 5-attempt done polling, re-load after
onboard, bounded status+error.message/status (never
tokens), resolved project/tier persisted sealed on the
connection, one forced-refresh retry on 401/403, and
embedded-pair refresh fallback for connections stored
with an empty client pair. Sync requires the project;
usage/chat resolve best-effort so a working lane is
never blocked. Device confirmation pending.

Quota follow-up (same day, Harry at 52a763f): "Quota
track still not shows" with real Kiro/Antigravity
connections. Eligible list/usage/parser verified
wired; two visibility traps remained: a stored
nav hide list from the force-hidden era keeps quota
hidden forever, and provider groups started collapsed
except the first, burying Kiro/Antigravity cards
behind the keyless lanes. Fix: quota joins
ALWAYS_VISIBLE_NAV_IDS (stored lists stripped, panel
cannot re-hide), every provider group starts
expanded, Kiro parse keeps displayName/remaining.
Reachability test now asserts rendered nav under a
stored quota hide + expanded groups; chunk proof in
smoke. Device confirmation pending.

## Quota data + onboard bounds (2026-12-30)

Harry device: Antigravity quota tracker no limit rows,
Kiro getUsageLimits 400, Antigravity sync stuck,
onboardUser 429. OmniRoute firsthand (MIT main):
usage/kiro.ts POST x-amz-json GetUsageLimits with
profileArn on runtime-region host, then codewhisperer
GET, then q GET; profile discovery across us-east-1/
eu-central-1 (kiroRegion.ts). usage/
antigravityWeeklyQuota.ts: groups may nest under
quotaSummary, bucket window from bucketId/displayName,
consumption nested remaining{remainingFraction,
resetTime}; usage/antigravity.ts per-model quotaInfo
fallback. Ours now matches those shapes; unknown AG
families slug-render instead of hiding. Onboard:
single-flight, 45s deadline, 429 backoff+jitter
honoring Retry-After (capped), 20s RPC timeout, sync
Cancel + 60s client cap, last-good kept. Device
confirmation pending.

## Antigravity sync loop / circuit breaker (2026-12-30)

Harry device: sync timeout 60s, "looping maybe".
Audit: resolve deadline was only checked at the onboard
loop top (RPC 20s/host x2 + backoff could overrun it),
single-flight waiters re-ran a failed resolve serially,
401/403 doubled the whole resolve, token grant had a
120s timeout, refresh had no single-flight/cooldown,
and a cancelled sync left the server job running so
the next sync queued 30s behind it. Auto-sync never
targets kiro/antigravity (sync_due_lanes is lanes +
custom nodes only). Now: hard budget wraps
load+onboard+refresh (sync 8s, chat/usage 3s, per-
connection sync 12s, control RPC 8s, token grant 15s),
429 fails fast unless Retry-After <=2s (one retry),
failure opens a persisted circuit breaker on the
connection (exponential 60s..900s, Retry-After wins)
so sync/usage/chat fail fast named with last-good/
static catalog kept, refresh is single-flight with a
60s failure cooldown, OAuth sync in-flight wait is
10s, UI client cap 25s. Device confirmation pending.
## Antigravity consumer-track project (2026-12-30)

Harry device: onboardUser 429 persisted through the
circuit breaker (cooldown 120s, attempt 2). Firsthand
OmniRoute/CLIProxyAPI parity check: consumer accounts
meter under shared `aicode-consumers`, returned by
loadCodeAssist only with `X-Aicode-Account-Track:
consumer` (untracked load answers tier-only); agy
discovery omits `project` when unknown. Shipped:
tracked daily load retry before onboard, listing
fallback omitted -> consumer (validated project
persisted, breaker cleared), quota/chat consumer
fallback, onboard allowed-default tier on prod,
bounded Google error reason, manual
Project ID in the connect dialog + existing-connection
save endpoint. Snap false-429/identity research
verified firsthand (minhgv/9router ANTIGRAVITY.md):
load/onboard minimal IDE-UA headers, no
X-Goog-Api-Client/Client-Metadata (silently refuses
provisioning), CLI metadata {ideType} only, prod
onboard; text chat drops requestType "agent"
(rate-limited false-429 bucket), inference gains
x-request-source + Client-Metadata. Persisted
project survives refresh (stored connection data).
Device confirmation pending.

## TokenHarbor fake-IP DNS (2026-12-30)

Harry device: all/free sync failed bare `URL not
allowed`. Root: DNS-answer SSRF recheck classified
device fake-IP answers (198.18/15 / CGNAT 100.64/10,
Clash/sing-box style) as private for the built-in
registry host. Fix: exact registry host over https is
trusted for private/fake-IP answers in sync and chat
pinning; metadata answers blocked; operator-repointed
node keeps full checks. Device confirmation pending.

## Antigravity empty listing (2026-12-30)

Harry device: sync cooling 900s attempt 6, omitted +
aicode-consumers listing "no models (response keys:
empty)". Root: control-plane headers manually sent
`Accept-Encoding: gzip` while wreq is built without
its gzip feature (cargo tree verified), so large JSON
arrived compressed, parsed Null, keys empty; rpc also
returned the first host's empty 200 without trying the
next. Fix: no manual accept-encoding (identity),
empty/non-JSON/{} success bodies fall through hosts
daily -> sandbox (OmniRoute/CLIProxyAPI discovery
chain) -> prod (CLIProxyAPI fetchAvailableModels {}
shape), breaker cooldown skips resolve but listing
attempts always run (stored untracked/tracked,
omitted, consumer tracked, deduped). Device
confirmation pending.

## TokenHarbor thinking + Kiro percent (2026-12-30)

Harry: TokenHarbor sync works, thinking not detected;
Kiro quota 50% at 0/50. Generic listing rows never
set reasoning: now explicit fields
(reasoning/thinking/supports_*/capabilities/
supported_parameters) then id/name heuristics
(thinking/reasoning/qwq, o1/o3/o4, deepseek-r,
gpt-5, claude opus/sonnet-4, gemini pro). Kiro root
was UI order: remaining=50 credits read as percent
before remainingPercentage=100; percentage and
used/total now outrank bare remaining.

## Caps context/output all providers (2026-12-30)

Harry: OpenCode+Kilo caps work; models UI show
context+max output like bansos-router-go, all
providers thinking/vision/effort/context/output.
Generic listing now parses limit spellings
(context_length/contextWindow/maxInputTokens,
max_output_tokens/max_completion_tokens/max_tokens,
limits{}) + input modalities (vision); Kiro
tokenLimits.maxOutputTokens, Antigravity
maxOutputTokens/outputTokenLimit + supportsThinking.
Model rows (registered + compatible) render
"200k ctx · 64k out" + effort range chips from caps.

## Usage unknown provider (2026-12-30)

Harry: usage 404 id b0b0... repeated (Gemini sync
75 models). Non-quota/unknown connection usage now
200 empty quotas + named message, no 404 poll spam.

## Warp quinn EIO / GSO (2026-12-30)

Harry device: quinn_udp sendmsg EIO (os error 5)
INFO+WARN per endpoint (188.114.96.1, 97.1,
162.159.192.1, 193.1, 195.1, 197.1), sample
attempt 1/6 trace/DoH reset. Root: GSO
multi-segment sendmsg unsupported on the device
network path; quinn-udp halts offload per socket
after losing the flight. Fix: custom AsyncUdpSocket
wrapper reporting max_transmit_segments=1 (GSO
off, GRO receive kept), quinn_udp log target pinned
to error unless RUST_LOG names it, auto/auto-h3
connect scan capped at 3 endpoints per attempt
(build rotation/exclusion keeps diversity), one
early H2 CONNECT-IP attempt after two H3 sample
failures then H3 diversity resumes, H2 final as
before. Forced h3/h2 unchanged. Device
confirmation pending.

- 2026-12-30 caps/settings: detected caps unified synced overlay all providers; Gemini native details merge; quota supported-only UI filter; reasoning_details/provider_metadata history strip (text -> reasoning_content) Zen/Kilo/custom.

## Zen/Kilo per-IP quota window (2026-12-30)

Harry: OpenCode 5h window, per-IP rate-limit
cooldown per provider zen/kilo; best region none
probed, free usage resets 17.5h UTC. Root: status
quotaReset was next UTC midnight and burnt keys
were shared across providers with 60m jitter capped
at UTC midnight. Fix: provider-scoped burnt keys,
lane threaded through ensure/rotate/admission/
prewarm, zen/kilo expiry exact rolling 5h from burn
(no UTC cap; larger burntMinutes wins), custom
lanes keep configured expiry, legacy unscoped keys
count for both until expiry. Status quotaWindows
per provider + earliest-reset compat fields; quota
tracker synthetic cards show per-IP 5h window.
Best region seeds from active/spare/last colo when
endpoint probes are empty, source labelled
probed/active/last/none. Device confirmation pending.
Smarter automatic 429 (Snap zero-config score/
countdown/reuse design): judge-combined best score = probed colo + cooldown countdown + identity source; candidate score = cooldown
seconds + colo/prefix/recent/country penalties, best
scored fallback wins; shortest-cooldown burnt
candidate retained only when reset <=60s and reused
after expiry, long-reset candidates discarded;
expired/long legacy entries pruned/capped; recent
egress reusable once its provider cooldown expired;
burnt lookups O(1); status cooldownQueue shortest
first with score=rank seconds; stored IPs hidden
(ledger egress/prefix masked, last/recent omitted,
active current egress still shown); burntMinutes
manual field removed from panel (zen/kilo automatic).

429 design proof (gate before implementation, Harry
2026-12-30: implement only if smarter than criteria/
references). Verdict: PASS on criteria axes; bench/
keypool remains a named gap, not claimed.

| Axis | pi-bansos | opencode-infinite | opencode-hop | This slice |
|---|---|---|---|---|
| Window | UTC-day burnt ledger | registration cooldown | bench/keypool | exact rolling 5h/IP, Zen/Kilo scoped separately |
| Candidate choice | first unburnt | endpoint failover | scored bench | judge score: countdown + colo/prefix/recent/country identity; best wins, not first |
| Cooldown reuse | wait for ledger expiry | n/a | keypool reuse | shortest countdown first; <=60s wait+reuse, long reset discarded, sampling continues |
| Best region | n/a | probed endpoints | bench | probed+active+spare+last judged by cooldown/region/source score; never "none" while live |
| Identity | /64 burn | identity epoch | keypool identity | duplicate/recent/prefix penalties + per-provider burn isolation |
| Privacy/perf/config | stored IPs shown | manual endpoints | bench config | stored IPs hidden in API/UI, O(1) scoped lookup, zero manual window config |
| Known gap | external WG | external WG | bench/keypool ahead | bench/keypool not implemented; no claim |

## omp combos + oc/kc published ids (2026-12-30)

Harry: omp combos not recognized; `/v1/models`
returned bare Zen/Kilo ids (`9router/hy4-flash`,
exact `9router/oc/hy4-flash`), oc+kc only. Root:
`/v1/models` published catalog ids verbatim (Zen/Kilo
bare; custom/kr/ag already prefixed) and combo rows
lacked the omp discovery fields model rows carry
(reasoning/architecture/limits/top_provider/thinking
ladder; empty/unresolvable combo lacked even
context/output). Fix: `/v1/models` Zen `oc/<bare>`,
Kilo `kc/<bare>` only, routing already resolved
`oc/`/`kc/` lane-scoped and bare still resolves;
combo rows full discovery shape, caps/limits
narrowest leaf, 128k/4k floor; per-key allowlist
bare == `oc/`/`kc/`/`combo/` spelling (same-prefix
or one-side-bare only, never oc==kc). Dashboard
published/inventory ids stay bare. Docs OMP refresh
note. Device confirmation pending.

## Warp/quota/logs render + SIN cert (2026-12-30)

Harry device PASS35 at 2fc734e, manual: omp kc/oc
pass, combo pass, Warp & quota tracker not, console
jump-to-latest not, Warp certificate failed SIN SG,
Warp UI still old. Bundle/cache verified firsthand:
App settings -> ProfileSettingsView -> WarpCard ->
WarpPanel (dead SettingsView not shipped); SW
network-first, never caches, index/sw no-cache,
hashed assets immutable. Roots were render gates,
not stale bundle: best-region/5h-IP labels inside
`status.active` (hidden exactly when cert-failed),
quota card message branch hiding per-IP rows, jump
button absolute inside scroll content + pre-layout
scroll. Cert root: enrolled pin endpoint rotated
out of bounded H3 scan; anycast SPKI pin failures
latched process UDP_BLOCKED and counted toward
early H2, forcing the SIN H2 pin loop. Fix as
CHANGELOG; regression tests warpPanelRender +
tls_pin_failure_does_not_force_early_h2. Device
confirmation pending.

Harry follow-up: Warp rotating ~2min, spam
registration failed http2/tls invalid. Root: no
total rotation deadline (fresh <=4 builds x sample
attempts x 10s trace, then pooled sampling), tls
fresh failures re-registered, warn per sample
attempt, registration API 30s timeout. Fix: 45s
rotation deadline, tls/http2 classified tls-pin
and fresh-fails to pooled at once, fresh <=3,
API 12s/5s connect, warn once per build.

Harry: combo picker thinking icon missing
oc/kc/gemini/harbor; TokenHarbor sync-all not
showing all in combo. Root: api_provider_models
zen/kilo {id} only, custom/oauth no caps;
LIVE_CATALOG_PROVIDERS excluded synced builtin/
OAuth lanes. Fix provider_model_entry caps for all
three paths, live gemini/tokenharbor/kiro/
antigravity, liveModelCaps capabilities/aliases.

Harry logs H2 198.2 cert attempts 3/4/6, wider scan
burnt SIN, best-scored 22142, escape flip h2 same
endpoint. Fix pin-failure registry 30min, H2 one
attempt, no flip to broken H2, scan cap 3, long
colo/prefix cooldown discarded.

## Warp automatic UI (2026-12-30)

Harry: Warp UI still old, moving to automatically
warp? Screenshot showed manual endpoint override
162.159.198.2 + toggles/numbers as the main panel.
Redesign: Automatic Warp status first (state pill,
current IP/colo/region/country, best region,
zen/kilo 5h/IP, cooldown queue shortest-first
bounded 8, counters, enable/rotate/refresh);
manual lanes/transport/endpoint/toggles/numbers/
fresh-rotate collapsed under Advanced details.
Broken override 162.159.198.2[:443] heals to empty
in normalize_warp + warpSettingsPayload (automatic
anycast); enrolled credential endpoint separate.
Tests: warp.test automatic/queue/endpoint,
warpPanelRender advanced-collapsed gate.
Device confirmation pending.

Harry after clearing endpoint: rotation fail-closed
attempt4 auto-h3 195.1, H2 pin 198.2 cert cooldown
not retried, H3 failing too. Root: UDP_BLOCKED
latch short-circuited auto-h3 onto H2 regardless of
pin cooldown; sequencer wasted an attempt on the
cooling pin; only first tried endpoint excluded.
Fix: h2_short_circuit (auto only, pin not cooling),
sequencer h2_unavailable = all auto-h3 + budget+2,
error carries all tried endpoints for exclusion,
H3 success unlatches UDP-blocked, auto H3 failure
with pin cooling surfaces H3 error for diversity.
Never direct. Test h2_cooldown_falls_back_to_h3_diversity.

## Warp bench/keypool + bounded until-200 (2026-12-30)

Harry: REAL automatic 429 smart rotation, rotate
until 200 bounded efficient, no manual config,
smarter than pi-bansos/opencode-infinite/
opencode-hop. Hop firsthand (parent-verified):
TkgJamuKeliling/opencode-hop binary-only, LICENSE
MIT inherited/NOASSERTION; Gretong local key
service = mass-registered free accounts keypool
(NOT implemented: no account farming); earlier
WARP <=6 reconnects x <=4 fresh addresses, burnt
skip 24h, extra proxy bench 10min. Behavior only,
clean-room own Rust.

Implemented (warp/bench.rs, spike split to
warp/spike.rs): pre-verified bench spares (default
3) promote best-scored first — provider/colo
cooldown dominates, then handshake latency, bench
age, transport, slot record — never FIFO; burnt/
duplicate bench passed over for clean bench.
Keypool: pooled registrations ordered by persisted
per-slot stats (success/failure, handshake EWMA
alpha 1/4, slot cooldown) in state.json slotStats;
burnt slot rests 10min, build failure 60s, cooling
slots skipped (all-cooling = soonest first, never
bricked); outcomes recorded on accept/prewarm/
burn/build-failure; fresh recycle resets stats.
Initial build, bench fill, and rotation candidates
all consume keypool order; identity epoch unchanged.
Rotate-until-200 bounded: automatic maxHops
default 8 clamp 1..=12, WarpHopBudget 75s deadline
from first claim shared across retry layers,
per-rotation timeout min(30s, remaining) — bench
swap is a pointer swap, sampling seen-set bounded.
Exhaustion surfaces verbatim 429 / fail-closed 502,
never silent direct, never 2min hang. Status/API/
CLI/UI expose benchReady/bench scores,
keypoolReady/keypool rows, autoHops (stored IPs
hidden); automatic panel shows bench/keypool/
auto-hops, Advanced labels updated.

Vs hop: 8 hops x bench+keypool(8)+replenish vs
6x4 reconnects; 5h/IP/provider burnt window +
10min slot bench rest vs flat 24h burnt skip;
scored bench + persisted keypool stats vs 10min
extra-proxy bench; no Gretong account farming.
Gap honest: bounded — saturated SIN pool can still
final-429 after 8 hops/75s; device leg pending.
Verified local: cargo test workspace 621/0 (bench
order/skip, keypool order/cooldown/EWMA persist,
budget deadline, config defaults), clippy
workspace all-targets -D warnings clean, fmt
clean, rustdoc clean, suppressions 0; web targeted
11/11, oxlint/oxfmt clean, vite build chunk proof
(Bench/Keypool/auto-hops in ProfileSettingsView).
warp/mod.rs 818 -> 461 (spike split out).

## Harbor envelope + SSE/Gemini/Warp-selector (2026-12-30)

Harry device PASS=56 FAIL=1 (harbor-models-provider):
provider-models reported `tokenharbor` pre-connection
but `openai-compatible-chat-tokenharbor` after seeding.
Root: custom-node branch returned node.id; built-in
materialized nodes leaked the internal sync-cache id
as public provider identity. Fix:
`builtin::provider_id_for_node` (catalog id for
gemini/tokenharbor, node id for user custom) used by
provider-models, caps, route-check, connection view.
Regression test asserts identity before/after seeding
for tokenharbor/gemini/google + caps + route-check,
no internal id leak; custom node-id identity kept.

SSE plain JSON in omp: stream request + JSON upstream
(custom/Gemini/TokenHarbor/Kiro/Antigravity/combo)
passed JSON to the SSE client. Chat/responses/
Anthropic stream transforms now raise JSON
completions to SSE chunks (role/reasoning/content/
tool_calls/finish, usage on include_usage, [DONE]),
normalize SSE bodies under wrong content-types,
guarantee [DONE], send no-cache/x-accel-buffering
headers, and ask custom upstreams for
text/event-stream on stream requests. Honest gap:
delivery is still buffered-whole-body (upstream
bytes().await, failover/guardrail/activity judge the
whole reply); true incremental streaming with
pre-commit peek + per-frame translation + backpressure
remains a named unit (Snap audit criteria), not faked
with a word drip.

Gemini slow/fallback (46s slow 200; repeated fallback
WARN attempt=0 status=429): custom/Gemini stream
attempts get a 20s first-byte (header) bound, then
fail over next connection/model; non-stream keeps
120s total. Preflight cooling/capability skips log
debug "preflight skip", warn only on real in-request
rejection.

Warp providers selector: Advanced comma-slug input
replaced by combo-picker-style searchable grouped
checklist + chips (Free zen/kilo, API Key
gemini/tokenharbor, custom nodes by prefix, saved
lanes preserved). Kiro/Antigravity excluded — send
paths not warp-wired, no dead toggle.

Warp rotate 502/30s burnt SIN: judged fallback
discarded colo-burnt long-cooldown candidates and
fresh treated colo-burnt as bad, so SIN-pinned
anycast had no acceptable candidate; full sampling
budget of slow builds exceeded the 30s rotation
timeout before finish_pooled could accept anything.
Fix: colo-only burnt (clean IP/prefix) is best-effort
fallback/accept in pooled (after bench drain) and
fresh; prefix-burnt long cooldown still discarded;
sampling deadline-aware (fallback reserve 8s, else
2s fail-fast); fresh duplicate near deadline ->
pooled; proactive rotation 30s timeout + deadline.

## Warp bench reliability + Kiro/Antigravity inference lanes (2026-12-30)

Bench/keypool safe fixes (audit): prewarm capacity
gate was `spares + building > wanted` (off-by-one,
spawned `wanted` workers, MAX sentinel counted) —
now a coordinator spawns only
`prewarm_deficit(spares, building, wanted)`
(full = 0, deficit 1 = 1, sentinel excluded) and
workers re-check `>=`. Outcomes persist on rotation
error/timeout/zero-budget and after prewarm
admission/failure; `accept` no longer persists
(ownership: deadline + proactive wrappers persist
every path, no duplicate) and persist failure logs
instead of swallowing. Replenishment picks the
first missing slot (`first_missing_slot`, sparse
{0,2} -> 1; count-based pick reused an existing
registration) and registers at most once per
rotation. Bench admission/promotion duplicate
detection is `egress_key` (/64), not exact IP.
Seen-set repeats are consecutive-only (new egress
resets) and the exhausting candidate is judged
before sampling stops. `pop_best_bench`/status
prune TTL-expired or task-finished spares; idle
check reads the previous last-used stamp (stamping
first made it `now - now`). Prewarm slot pick is
strict-cooldown (`keypool_order_policy`
allow_cooling=false); rotation/initial emergency
all-cooling fallback unchanged.
Named gaps, deliberately not this unit:
deadline-through-build refactor (builds still run
under their own trace/connect budgets inside the
rotation timeout, not one threaded deadline) and
lock refactor (rotation still holds the inner lock
across builds; prewarm/ensure single-flight shapes
unchanged).

Kiro/Antigravity Warp inference-only opt-in:
`client_with_port` / `client_timeout_port`
(`.no_proxy()` then `socks5h://127.0.0.1:port`,
custom-lane shape); every auth/sync/usage/refresh/
project caller stays direct (`None`). `send_once`
resolves `warp_lane_port_budget(state,
"kiro"|"antigravity", budget)` fail-closed (502,
never direct when selected) and passes the port
into `send_chat`, applied only to the inference
POST; loopback stub bases
(`KIRO_UPSTREAM_BASE`/`ANTIGRAVITY_UPSTREAM_BASE`)
skip the proxy. 429 with a lane active is a
verbatim terminal reply (`warp_429_terminal`, body
+ Retry-After preserved): account quota, so no
burn, no reactive rotation, no endpoint/host or
connect retry, outer attempt driver does not
redial. Config aliases `kr`->`kiro`,
`ag`->`antigravity` in `normalize_warp` (defaults
stay zen/kilo); UI selector lists both in Auth
(`kr/`/`ag/` models, inference only), exclusion
note removed.

Incremental streaming, all lanes (2026-12-30,
local only, no device claim): every chat attempt
normalizes to chat SSE incrementally — Zen chat
wire (tool-call filter) and responses wire
(`ChatStreamDecoder`), Kilo passthrough, custom
openai passthrough + anthropic-compatible
(`AnthropicSseDecoder`), Kiro eventstream
(partial-frame decode, tool-input deltas, metering
usage, metadata-only empty error frame),
Antigravity Gemini SSE (content/reasoning/tool/
thought-signature deltas, empty error frame).
Combo fallback/smart/sticky commit the winning
member live; fusion panel legs stay buffered by
construction, judge/single-answer final leg
streams with panel activity attached. Chat,
messages, and responses lanes commit live on
`stream:true`; playground/evals/media stay
buffered. Pre-commit peek over normalized frames:
error frame, transport failure, or no decisive
frame inside 20s from dial fail over uncommitted
(Zen identity/Warp hops judge buffered 429 first;
Kiro/Antigravity endpoint/host failover and
terminal Warp 429 unchanged); non-SSE/JSON buffers
whole (envelope/raise parity); 64KiB peek cap.
Committed: bounded mpsc (16 x <=64KiB), producer
backpressures upstream, outbound pipeline =
guardrails per-channel hold-back (mask/block,
audits + schema at stream end, precommit 451 when
blocked before any release, lane terminal after
commit) -> privacy restore (split placeholders
held across frames) -> lane encoder (chat /
Anthropic / Responses, start/finish/fail
terminals). Client disconnect records
499/`client_disconnected`, mid-stream transport
failure sends the lane terminal and records
502/`stream_error`; activity/TPM/session/permit
settle at stream end from scanned normalized
usage/finish. Local drip timing proof: custom
openai/anthropic, messages, responses, combo,
guardrails-mask (400ms drip, first chunk
+7..+426ms vs upstream complete +1207..+1607ms)
and Zen chat/responses, Kiro, Antigravity
transform drips (300ms spacing). Named gaps: Kilo
has no loopback stub seam (shared peek/producer
timing proven via custom; kilo code unchanged),
fusion final-leg timing not separately dripped
(shared attempt driver proven via combo), 120s
wreq total timeout still bounds a whole stream,
device/omp streaming unproven.

## Warp supervisor split + deadline/lock refactor (2026-12-30)

Closes the two named gaps above. Split (every Warp
file <=800 lines): rotation dispatch + pooled
sampling/judge to `warp/rotation.rs`, endpoint
candidates to `warp/endpoints.rs`, status/quota impl
to `warp/status.rs`, bench prewarm fill to
`warp/bench.rs`; `supervisor.rs` keeps types, setup,
ensure-active and the rotation entry.

Deadline-through-build: one rotation deadline
(30s, capped by the caller's remaining hop budget)
is threaded through gate wait, fresh pacing,
registration, per-endpoint H3 connect, H2 connect,
egress trace and shortest-cooldown reuse; each leg
budget is `min(own cap, remaining)`. No outer
timeout cancels a build mid-flight or discards the
judged fallback; sampling reserve (8s fallback /
2s fail-fast) unchanged. Initial/prewarm builds
pass no deadline and keep their leg budgets.

Status-lock: rotations serialize on a dedicated
rotation gate; the inner lock is held only for
short sync sections (slot choice/marking, bench
pop, judging, accept, persist, status render).
Builds run lock-free, so status/quota/epoch/
ensure-active answer mid-rotation; status reports
`rotating`. Proactive rotation skips when the gate
is busy and serves the current egress; a queued
rotation whose gate wait exhausts its deadline
fails closed without burning. Rotation/prewarm/
fresh builds mark `building_slots`, so keypool and
fresh-slot picks never race a prewarm build on the
same slot. Named gaps: persist/status sync IO
still runs under the short inner lock; registration
and H2 legs are deadline-cancelled futures (same
cancellation shape the old outer timeout had);
`rotating` is API-only, the settings panel does
not poll on it yet.


## Warp reset-account automatic (2026-12-30)

Audit vs pi-bansos / opencode-infinite / usque /
warpgo (behavior only): references reset/re-register
and accept the first new egress, burnt = exact
address. Ours pooled-reused, rejected prefix/recent,
burnt prefix+colo+country (the whole shared SIN
pool), and wider-scanned anycast endpoints until
the 30s rotation deadline 502'd on device.

Implemented: manual/reactive `rotate_gated` always
`rotate_fresh` (reset account; `forceRegistration`
legacy always-on); first egress accepted, only
exact-IP duplicate/exact-IP provider-burnt retries
(bounded) then pooled fallback; registration
cooldown/failure also pooled fallback. Proactive
stays bench/keypool pooled (efficiency, no API
call). `burn_current` writes exact IP only;
`egress_key` is the exact address v4/v6;
`prune_burnt` drops legacy prefix:/colo:/country:
and /64//32 keys on sight (device upgrade heals).
Candidate flags/score: exact burnt/duplicate only.
Build: one sampled egress judged, no region/country
wider scan, endpoint candidates are the enrolled
credential endpoint(s) only (no anycast list, no
8443 tail, no slot rotation, no probe ordering).
Country loop + colo transport flip removed from
rotation dispatch (config fields/status compat
only). UI: force-registration toggle removed,
Rotate = "Reset account + rotate".

## Kiro/Antigravity account email (2026-12-30)

Harry: neither stored an email. Audit: the
`oauth_connections.email` column, `/api/connections`
row exposure, and dashboard email display/masking all
existed; both connect paths passed `email: ""`
(Antigravity even requested `userinfo.email` scope
and never read it), so rows showed no email and the
stable per-account id fell back to access-token hash
(re-login duplicated instead of replacing).

Implemented: Antigravity `finish_connect` resolves
email from the `id_token` claim or Google
`oauth2/v2/userinfo` (stub-aware, 8s, best-effort);
Kiro resolves from token/social response fields,
access-token JWT claim, or
`getUsageLimits?isEmailRequired=true`
(`userInfo.email`, 8s, best-effort) on device/social/
exchange/import (API-key: none). Existing email-less
rows backfill fill-only (`oauth_update_email`, never
overwrites) on the next quota read for both
providers; re-exchange without a resolved email
keeps the stored one. Kiro usage payload carries
`email` when upstream answers it. Device leg
pending (real-account email display + backfill).

## Warp probe a5f83cd diagnosis (2026-12-30)

Device PASS=92 FAIL=6: Zen stream 429 after 50.6s
(8 hops exhausted, 75s deadline unspent — hop bound
stopped rotation, every SIN egress 429) and
log-no-cert-spam (grep found
CERTIFICATE_VERIFY_FAILED; probe leg dumped the
icon body, fixed to dump log tail). Roots/fixes:
endpoint candidates appended the non-enrolled H2
anycast default, so H3 scans dialed an endpoint
whose cert fails the per-enrollment SPKI pin —
candidates are enrolled v4+v6 only now, test
asserts the exact list. Pin-failure memory keyed
by endpoint alone poisoned fresh registrations
(new pin, same endpoint) for 30min — keyed by
endpoint+pin now; generic tls/http2 errors no
longer classify as pin scope. Zen executor burned
3 identity rotations per egress on IP-quota 429s —
Warp reactive lane surfaces 429 at once and hops
egress. Automatic maxHops 8 -> 15 (clamp 15,
stored 3/8 heal, opencode-infinite headroom)
inside the same 75s deadline. VM real-network
repro blocked (UDP/H2 egress broken in VM today,
502 fail-closed, no cert spam); device leg pending
Harry approval, no commit/push/probe yet.

Observability/retention + detailed logs + playground
+ tutorials unit (2026-12-30, dirty on f4823b4 with
Warp fix, no commit/push/probe): retention settings
enforced (bounded passes, 60s config refresh, never
per-request), storage/status view, detail caps +
redacted headers fields, playground grouped picker/
mobile/thinking/headers with reasoning_effort +
thinking passthrough in playground_body, provider
tutorial panel reachable from detail + overview.
Verified: cargo 663/0, clippy -D warnings clean,
fmt clean; web targeted vitest 56/56, build OK;
svelte-check 2 pre-existing errors in untouched
KiroConnectPanel/ProviderOAuthModal. Forward wiring
follow-up: ingress captures effort/thinking (chat
reasoning_effort, responses reasoning.effort,
Anthropic output_config.effort + thinking shapes)
and caller headers; record resolves caps from the
served model, upstream error from the forward error
/ terminal Warp 429 body, response headers from the
reply/live stream; combo/fusion legs carry their
panel model's caps/error/headers; media lanes too.
Manual prune endpoint now enforces the persisted
retention settings over requestDetails only
(byAge/byCount/bySize, dry-run wouldDelete, fresh
config read; previously retentionDays default 7
with ledger rows deleted too and bySize always 0).
Gaps: upstream provider headers not exposed to
playground, device leg pending.
