//! models.dev synced catalog: pricing, modalities, and token
//! limits — parse, cache shape, and lookup keying.
//!
//! Ported from 9router-go `internal/providers/catalog_sync.go`
//! and `aliases.go` at pin `82f140b`, three-way checked
//! against decolua/9router `src/lib/modelCatalog/sync.js` +
//! `open-sse/providers/catalogOverride.js` at pin `44e0aa4`.
//! Modalities key `"<provider>:<base>"` under every alias
//! spelling (Go/JS agree gateways disagree, so no bare-model
//! stacking at write time; a bare key a foreign writer left
//! still resolves at read time, as in Go). Limits key by raw
//! provider id -> base id (Go; JS stores only deltas against
//! its registry tables with a 10% tolerance — not ported,
//! the Go full-limit shape is the shipped cache contract).
//! A foreign cache section this port cannot parse typed is
//! still preserved verbatim as raw JSON across rewrites,
//! never clobbered with empty maps. The source is
//! <https://models.dev/api.json> (MIT; Go/JS MIT).
//!
//! Keying consequence, stated plainly: pricing seeds
//! canonicalize `zen`/`oc` to `opencode`, so the Zen lane
//! resolves models.dev `opencode` rows; `kilo`/`kc`
//! canonicalize to `kilocode`, which has no models.dev
//! mapping (only `kilo-gateway` maps to `kilo`), so the
//! synced layer never prices the Kilo lane — static tables
//! and the user overlay do. That is Go's keying gap,
//! preserved exact, not synced coverage of both lanes.
//!
//! Parse memory is bounded by borrowed raw slices
//! (`serde_json` `RawValue`): no whole-body DOM. Measured
//! 2026-12-23 on the live body (7,428,740 bytes, 330
//! providers, 12,984 rows): the previous DOM parse peaked
//! at 95.1MiB RSS (~13x body) and 558.6MiB on a 48MiB
//! scaled body under the 50MiB cap — too much for an
//! entry-level phone; the raw-slice parse peaks near
//! body + price map (re-measured figures in
//! `docs/PORTING.md`).
//!
//! Deliberate divergences, recorded in `docs/PORTING.md`:
//!
//! - Per-row lenient parse: a malformed, negative, or
//!   missing-input/output price row is dropped and counted in
//!   [`SyncedPricing::malformed`]; Go fails the whole sync on
//!   a type error and passes negative rates through. The same
//!   leniency covers a malformed `modalities`/`limit` object
//!   (that aspect drops and counts; the row's other aspects
//!   still land). A whole-body bad JSON still errors,
//!   retaining the old snapshot (the server layer owns that
//!   decision).
//! - Deterministic order: providers/models are visited in
//!   document order (first-seen dedupe per provider+base,
//!   later provider wins a key collision) and reverse-alias
//!   keys are emitted in table order; Go iterates maps, so
//!   both are nondeterministic there.
//! - The cache persists `etag` (JS-like; Go loses it on
//!   restart) plus `lastError`/`malformed` extras Go/JS
//!   loaders ignore, so `doctor` can label source, staleness,
//!   rows, dropped rows, and the last sync error. Go/JS have
//!   no per-price source labelling; the doctor line is the
//!   labelling addition, prices themselves stay unlabelled.

mod aliases;
mod cache;
mod keying;
mod time;
mod types;

#[cfg(test)]
mod tests;

pub use cache::CatalogCache;
pub use keying::{catalog_base_id, catalog_provider_keys, resolve_alias};
pub use time::{format_rfc3339_ms, parse_rfc3339_ms};
pub use types::{SyncedLimits, SyncedLongContext, SyncedModalities, SyncedPrice, SyncedPricing};
