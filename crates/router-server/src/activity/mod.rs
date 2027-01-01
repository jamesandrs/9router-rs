//! Usage/activity store. Reads are Go-shaped
//! (9router-go `internal/handlers` usage views over these events).
//! J1/J2 JSONL writer removal: SQLite `usageHistory` is the only
//! activity store. No JSONL is written and there is no JSONL
//! read fallback (`ROUTER_ACTIVITY_DB=off` is a logged no-op;
//! a corrupt/unopenable DB is an explicit error state, never
//! a silent empty store). Pre-J1 month files
//! `events-YYYY-MM.jsonl` are migrated once on open
//! (idempotent backfill, corrupt lines counted) and renamed
//! `events-YYYY-MM.jsonl.migrated` — never deleted — so
//! prune/clear can never resurrect from stale JSONL.
//!
//! Persistence under `<data_dir>/activity`: per-month day
//! rollups `usage-YYYY-MM.json` and `activity.sqlite3`, a
//! rusqlite/bundled-SQLite store
//! with Go-named tables (`usageHistory`/`usageDaily`/
//! `requestDetails`, DDL-compatible columns; `tokens`/`meta`/
//! daily payloads are 9router-rs shapes and credential columns
//! stay empty). Detailed-log upgrade: correlation id / TTFT /
//! stream-chunk columns on the ledger row, redacted bounded
//! (32 Ki chars, secret keys + inline images masked) client
//! request/response payload columns on the retention-pruned
//! detail row — detail pruning drops payloads, history and
//! correlation survive; observability mode gates recording
//! (and therefore payload capture) as before.
//! There is no JSONL rollback after J1; recovery from a
//! corrupt DB is restoring a backup (the `.migrated` files
//! preserve the pre-J1 history for manual re-import).
//! Retention (`observability::RetentionSettings`, persisted
//! config keys): `requestDetails` diagnostic rows are pruned
//! past `retentionDays` (default 30) / newest
//! `maxRequestRecords` (default 1000) / `maxStorageMb` used
//! bytes: drained fully in bounded chunks on open, one chunk
//! on the record path when due (6h, 60s while a backlog
//! remains, immediately when the persisted settings change,
//! or on any write that lands over the count cap). History
//! reads reconstruct from `usageHistory`,
//! so detail pruning loses no usage history; the request-log
//! list reads retained detail rows only, so its total falls
//! to the cap instead of counting the ledger.
//! `usageHistory` is the ledger: kept
//! until the operator prune endpoints run (Go ledger opt-in
//! parity). Pre-migration JSONL backups keep the 3 newest per
//! month file. A legacy `<data_dir>/activity.json`
//! is migrated on open and renamed `activity.json.migrated`.
//! Day/month keys are local-time (JS `usageDaily` dateKey
//! behaviour; Go daily is UTC — stated divergence); the local
//! zone is read from `TZ`/`/etc/localtime` (`TZif`).
//!
//! Recorded/diffed/gated in `docs/PORTING.md`
//! (`Stats`/`GetEvents`/`GetInFlight` window logic over imported
//! events at an injected fixed offset). Deliberate divergences:
//! rollups save synchronously on record instead of the original's
//! 5s debounce (same files, more durable), and month-file reads
//! load whole files instead of byte-chunked reverse reads
//! (same results, more memory on huge histories).

mod db;
mod doctor;
mod jsonl;
mod observability;
mod prune;
mod read;
mod redact;
mod stats;
mod store;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_j1;
#[cfg(test)]
mod tests_j2;
#[cfg(test)]
mod tests_observability;
mod types;
mod tz;

pub use doctor::doctor_line;
pub use observability::RetentionSettings;
pub use prune::DetailPruneReport;
pub use redact::{redact_headers, redact_payload};
pub use store::{DbReport, Store};
pub use types::{Event, InFlight, Input, ModelRollup, UpstreamRollup, UsageStats};
pub use tz::{Tz, window_start};
pub(crate) use tz::{civil_from_days, day_start_of, days_from_civil, local_civil};

const RECENT_CAP: usize = 2000;
/// In-flight (pending) rows kept: a leaked flight (panic
/// path, `end_request` never called) must not grow the map
/// or its sequence without bound; the oldest pending row
/// is evicted past this cap.
const IN_FLIGHT_CAP: usize = 1000;
/// Leak guard only: a running request stays pending in
/// Request Logs however long it runs (`end_request` is
/// the normal removal); entries older than this are a
/// leaked flight (panic path), not a live request.
const IN_FLIGHT_TTL_MS: i64 = 3_600_000;
/// Shape version stamped into SQLite `tokens`/`meta`/daily
/// payloads (`_v`) so a future shape change is detectable on
/// read; rows written before the marker read as version 0.
const PAYLOAD_VERSION: i64 = 1;
/// Runtime `busy_timeout` on the DB connection. The store
/// mutex is held across `record`, so Go's 5000ms would stall
/// every request path touching the store behind a locked DB;
/// 100ms bounds that stall, then the insert fails and is
/// counted+logged (the event stays in the recent ring and
/// rollups; activity is observability, chat never blocks).
/// Open/migration keeps 5000ms: the store is not yet shared.
const DB_BUSY_TIMEOUT_MS: i64 = 100;
const DB_INIT_BUSY_TIMEOUT_MS: i64 = 5000;
/// Rows deleted per retention pass at most: bounds the
/// record-path stall; a backlog drains over later passes.
const RETENTION_CHUNK: usize = 1000;
/// Go retention loop interval (6h); the pass also runs on
/// open instead of Go's 60s initial delay (stated divergence:
/// no timer thread, record path checks the clock).
const RETENTION_INTERVAL_MS: i64 = 6 * 3_600_000;
