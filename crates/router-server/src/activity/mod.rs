//! Usage/activity store. Reads are Go-shaped
//! (9router-go `internal/handlers` usage views over these events).
//! A1 read-switch: SQLite `usageHistory` is the primary read
//! source; the JSONL month files remain the dual-write
//! fallback/rollback store (`ROUTER_ACTIVITY_DB=off`, corrupt
//! DB, or a failed DB read all serve JSONL, counted+logged).
//!
//! Persistence under `<data_dir>/activity`: append-only month
//! files `events-YYYY-MM.jsonl` (one JSON event per line, mode
//! 0600), per-month day rollups `usage-YYYY-MM.json`, and (A1)
//! `activity.sqlite3`, a rusqlite/bundled-SQLite dual-write store
//! with Go-named tables (`usageHistory`/`usageDaily`/
//! `requestDetails`, DDL-compatible columns; `tokens`/`meta`/
//! daily payloads are 9router-rs shapes and credential columns
//! stay empty — no verbatim content or keys are stored). JSONL
//! is untouched by migration; rollback is deleting/renaming
//! the DB or `ROUTER_ACTIVITY_DB=off` (JSONL then serves every
//! read, and the next DB open backfills what it missed).
//! Retention (Go `usage_retention.go` bounds): `requestDetails`
//! diagnostic rows are pruned past 30 days / newest 5000 on
//! open and at most every 6h on the record path — history
//! reads reconstruct from `usageHistory`, so detail pruning
//! loses no usage history. `usageHistory` + JSONL are the
//! ledger: kept until the operator prune endpoints run, which
//! bound both stores together (Go ledger opt-in parity).
//! JSONL backups keep the 3 newest per month file. A legacy `<data_dir>/activity.json`
//! is migrated on open and renamed `activity.json.migrated`.
//! Day/month keys are local-time (JS `usageDaily` dateKey
//! behaviour; Go daily is UTC — stated divergence); the local
//! zone is read from `TZ`/`/etc/localtime` (`TZif`).
//!
//! Recorded/diffed/gated in `porting/README.md`
//! (`Stats`/`GetEvents`/`GetInFlight` window logic over imported
//! events at an injected fixed offset). Deliberate divergences:
//! rollups save synchronously on record instead of the original's
//! 5s debounce (same files, more durable), and month-file reads
//! load whole files instead of byte-chunked reverse reads
//! (same results, more memory on huge histories).

mod db;
mod doctor;
mod jsonl;
mod prune;
mod read;
mod redact;
mod stats;
mod store;
#[cfg(test)]
mod tests;
mod types;
mod tz;

pub use doctor::doctor_line;
pub use store::{DbReport, Store};
pub use types::{Event, InFlight, Input, ModelRollup, UpstreamRollup, UsageStats};
pub use tz::{Tz, window_start};
pub(crate) use tz::{civil_from_days, day_start_of, days_from_civil, local_civil};

const RECENT_CAP: usize = 2000;
const IN_FLIGHT_TTL_MS: i64 = 120_000;
/// Shape version stamped into SQLite `tokens`/`meta`/daily
/// payloads (`_v`) so a future shape change is detectable on
/// read; rows written before the marker read as version 0.
const PAYLOAD_VERSION: i64 = 1;
/// Runtime `busy_timeout` on the dual-write connection. The
/// store mutex is held across `record`, so Go's 5000ms would
/// stall every request path touching the store behind a
/// locked DB; 100ms bounds that stall, then the insert fails,
/// is counted+logged, and the JSONL record stands (Pax A1
/// round 1). Open/backfill keeps 5000ms: the store is not yet
/// shared then.
const DB_BUSY_TIMEOUT_MS: i64 = 100;
const DB_INIT_BUSY_TIMEOUT_MS: i64 = 5000;
/// Go `DefaultRequestDetailRetention` (30d) and
/// `retentionMaxRows` (5000) for the diagnostic detail table.
const DETAIL_RETENTION_MS: i64 = 30 * 86_400_000;
const DETAIL_MAX_ROWS: i64 = 5000;
/// Go retention loop interval (6h); the pass also runs on
/// open instead of Go's 60s initial delay (stated divergence:
/// no timer thread, record path checks the clock).
const RETENTION_INTERVAL_MS: i64 = 6 * 3_600_000;
