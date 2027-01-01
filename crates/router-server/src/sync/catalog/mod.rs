//! models.dev synced-catalog sync (pricing, modalities,
//! limits): cache load at
//! boot, background refresh off the request path, and the
//! `doctor` source/staleness line.
//!
//! Go `StartBackgroundCatalogSync`/`SyncModelCatalog`
//! (`internal/providers/sync::catalog.go` @ `82f140b`): first
//! sync 30s after boot, then every 24h, `ETag`/
//! `If-None-Match` with 304 keeping the snapshot, non-200
//! recorded as the last error, 50MiB body cap, 60s timeout,
//! cache at `<data_dir>/model-catalog.json`. The client is
//! the plain wreq pattern the Kilo catalog fetch uses, never
//! the Zen Bun-fingerprint client: models.dev is not a lane
//! upstream and must not see a lane identity.
//!
//! Divergences (ledger in `docs/PORTING.md`): cache file
//! mode 0600 (Go 0644); the `ETag` persists in the cache and
//! is restored at boot (JS-like; Go loses it on restart);
//! schema resync: a pre-modalities cache (prices present,
//! modalities/limits empty, no `schemaVersion` stamp)
//! resyncs promptly and unconditionally — its persisted
//! `ETag` is not sent, so a 304 cannot keep the empty
//! sections forever (JS gates `if-none-match` on
//! `fileVersion === CATALOG_VERSION`; Go never restores
//! the `ETag`). A successful sync stamps the current
//! schema; a failed heal keeps the old snapshot/stamp and
//! retries on the normal 24h cadence or next boot, never
//! in a loop. `ROUTER_CATALOG_SYNC=off` kill-switch (JS parity; the
//! seeded cache still loads and prices, only the background
//! refresh stops); failures retain the old snapshot and
//! persist `lastError` into the cache so `doctor` can label
//! it; a foreign cache section that cannot parse typed is
//! preserved verbatim across every rewrite (sync, failure,
//! 304) — never clobbered with empty maps; a successful
//! sync's typed modalities/limits supersede the raw
//! sections they replace.
//!
//! Keying honesty: seeds canonicalize `zen`/`oc` to
//! `opencode`, so synced prices the Zen lane via models.dev
//! `opencode` rows; `kilo`/`kc` canonicalize to `kilocode`,
//! which never reaches a models.dev `kilo` row (only
//! `kilo-gateway` maps there), so synced never prices the
//! Kilo lane. Go's keying gap, preserved exact; `doctor`
//! states it on every line rather than implying both lanes
//! are covered.

mod doctor;
mod fetch;
mod state;

#[cfg(test)]
mod tests;

pub use doctor::doctor_line;
pub use fetch::sync_once;
pub use state::{
    CACHE_FILE, FIRST_SYNC_DELAY, MAX_BODY_BYTES, SCHEMA_RESYNC_DELAY, SYNC_INTERVAL, SyncedState,
    cache_path, first_sync_delay, load_cache, load_cache_async, sync_disabled,
};
