//! Zen session identity and opencode header shaping.
//!
//! Ported from bansos-router-go `internal/upstreams/clients.go`
//! (identity + headers half) under rust-anything: recorded through
//! wrappers that inject the full state (identity file, local OpenCode
//! DB fixture, cache, burned session, rotation count, env) and
//! normalize freshly minted values to placeholders
//! (`docs/PORTING.md`).
//!
//! The gate keys free quota to IP plus session identity: a burned
//! (rate-limited) session is discarded, a fresh rotated identity is
//! minted, and the UA pool + TLS fingerprint variant advance with the
//! rotation count. Inbound opencode session headers pass through
//! verbatim so the upstream sees the harness's own identity — unless
//! that session is the burned one.
//!
//! Named gaps: reading the local OpenCode SQLite DB itself is a later
//! unit — [`ZenIdentityStore::local_identity`] is injected by the
//! caller until then. Env override names are this fork's own
//! (`ROUTER_OPENCODE_UA`, `ROUTER_ZEN_ROTATION`).

mod headers;
mod ids;
mod local;
mod model;
mod store;
#[cfg(test)]
mod tests;

pub use ids::{
    canonical_header_key, fresh_session_id, header_get, lower_header_clone, open_code_ua,
    request_id_at, session_id_at, time_hex_from, unstable_random, zen_rotation_disabled,
    zen_ua_for_count, zen_ua_for_variant,
};
pub use local::{SqliteCell, candidates, pick_local, sqlite_order_key};
pub use model::Identity;
pub use store::{IdentityPool, PooledIdentity, RandomSource, Rotated, ZenIdentityStore};

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Env pin for the opencode user agent.
pub const OPENCODE_UA_ENV: &str = "ROUTER_OPENCODE_UA";
/// Env kill switch: `off` disables identity rotation.
pub const ZEN_ROTATION_ENV: &str = "ROUTER_ZEN_ROTATION";
/// Caller-UA policy: `preserve` (default, caller UA
/// rides initial attempt, rotation replaces it) or
/// `full` (pool UA bound to TLS variant always).
pub const ZEN_UA_POLICY_ENV: &str = "ROUTER_ZEN_UA_POLICY";

/// Current unix time in millis.
#[must_use]
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Identity file path under a data dir.
#[must_use]
pub fn file_in(dir: &Path) -> PathBuf {
    dir.join("zen-identity.json")
}
