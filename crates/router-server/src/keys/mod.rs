//! Client API keys: storage + dashboard CRUD (unit 1a-i).
//!
//! Ported from 9router-go `internal/handlers/dashboard/apikeys*.go`
//! @ `82f140b` (recorded with rust-anything; counts in
//! `docs/PORTING.md`), with Jayden/Pax-approved divergences:
//!
//! - Secrets are minted server-side only (`sk-` + 64 hex from 32
//!   OS-random bytes), shown once in the create/rotate response,
//!   and stored only as a SHA-256 hash + masked display. Go
//!   stores plaintext and reveals it to dashboard callers; here
//!   the list always answers `key: ""`, which the vendored UI
//!   already handles (reveal button hidden, copy errors honestly
//!   instead of copying the mask).
//! - No caller-supplied secret or id on create (Go accepts both).
//! - Governance G1+G2 (2026-12-24): `expiresAt`,
//!   `allowedModels`/`access.allow`, `rateLimitRpm`,
//!   `rateLimitConcurrency`, `tokenQuota`, period budget
//!   (`limitMicros`/`budgetUsd`, `limitTokens`,
//!   `budgetPeriod` daily/weekly/monthly/total UTC),
//!   `alertPct`, `hardCutoff`, `metadata`, (Governance V1)
//!   `rateLimitTpm`/`rateLimitRph`/`rateLimitRpd`, and
//!   (Governance V2) `contextLimit`, and (Governance V3)
//!   `queueTimeoutMs`, (Governance V4) the temporary
//!   budget raise (`tempBudgetIncreaseMicros` +
//!   `tempBudgetExpiry`, read-time reversion), and
//!   (Governance V5) per-session caps
//!   (`maxBudgetPerSession`/`maxIterations`/
//!   `requireSessionID`, in-memory 24h idle evict), and
//!   (Governance V6) plan templates (`planId`,
//!   `/api/plans*`, global->plan->key resolution,
//!   delete nulls keys) are
//!   stored and enforced
//!   (enforcement in `crate::governance::gate` + the models
//!   lane; spend/tokens read from activity, main row only,
//!   fusion legs excluded; context ceiling trims history
//!   then refuses, `crate::governance::context`). Remaining
//!   fields (templates, V7)
//!   stay an explicit 501 named gap when nonzero:
//!   accepting-and-ignoring them would silently lie. An
//!   expired key answers the identical 401 shape as an
//!   unknown secret (no expiry oracle; divergence from Go's
//!   distinct message, Jayden criteria).
//! - Enforcement (1a-ii, this file's auth section): stored
//!   count > 0 enforces on every engine lane with no loopback
//!   exemption; zero stored keys = auth off (fresh installs and
//!   delete-last-key both reopen, never a lockout). A toggled-off
//!   key still counts as stored, so enforcement stays and that
//!   key answers inactive. Every lookup reads the DB (no auth
//!   cache), so toggle/rotate/delete revoke on the next request.
//!   An absent keys DB is the fresh-install state (open creates
//!   it empty = auth off); a present-but-corrupt or
//!   present-but-unreadable DB fails closed (503 on `/v1/*`),
//!   never open. Dashboard session + bind revisit landed in 1a-iii (`auth`).
//! - Reachability (Pax round-2 blocker): every `/api/keys*`
//!   route passes [`guard`] at the HTTP edge: peer must
//!   be loopback (unknown peer fails closed), `Host` must be a
//!   loopback/localhost authority (DNS-rebinding), and
//!   `Origin`/`Referer`/`Sec-Fetch-Site`, when present, must be
//!   same-origin (browser-to-loopback CSRF). Headerless loopback
//!   callers (curl device probe) still work. Since 1a-iii a
//!   valid dashboard session + same-origin evidence is the
//!   alternative path (LAN dashboard); the peer check itself
//!   was augmented, not silently dropped.
//!
//! Storage is a separate `<data_dir>/keys.sqlite3` (0600, WAL,
//! `synchronous=FULL`), not the activity DB, so the activity
//! rollback (`ROUTER_ACTIVITY_DB=off`, delete/rename) can never
//! take credentials with it. `config.json` is untouched. Before
//! every mutation the DB is snapshotted with `VACUUM INTO` to
//! numbered 0600 backups (`keys.sqlite3.bak.1..3`, retention 3);
//! a failed backup fails the mutation rather than proceeding
//! unbacked. Snapshots coalesce within 60s so a mutation burst
//! cannot rotate away every good backup or churn disk; the
//! newest snapshot is then at most 60s stale. Secrets are
//! never logged.

use std::time::Duration;

use serde_json::{Value, json};

mod auth;
mod guard;
mod ops;
mod parse;
mod plans;
mod secret;
mod store;
#[cfg(test)]
mod tests;

pub(crate) use auth::rfc3339_ms;
pub use auth::{
    AuthBackoff, AuthIdentity, AuthVerdict, BACKOFF_MAX_IPS, BACKOFF_THRESHOLD, BACKOFF_WINDOW_MS,
    MSG_BACKOFF, MSG_EXPIRED, MSG_INACTIVE, MSG_INVALID, MSG_MISSING, MSG_STORE_DOWN, auth_record,
    extract_presented,
};
pub use guard::{
    doctor_line, guard, host_is_loopback, is_loopback, origin_matches_host, store_unavailable,
};
pub use ops::{OpNow, UsageFn, UsageSeams, apply_op, apply_op_with_usage};
pub use secret::{constant_time_eq, mask_secret, mint, rfc3339_utc};
pub use store::KeyStore;

/// Governance domain types live in `crate::governance`;
/// re-exported here so key storage/auth callers keep one
/// import surface.
pub use crate::governance::{KeyPolicy, RateLimiter, period_window};

/// Go `maxAPIKeyNameLen` / `maxAPIKeyNoteLen` (bytes).
const MAX_NAME_LEN: usize = 100;
const MAX_NOTE_LEN: usize = 500;
/// Go `maxBulkDeleteIDs`.
const MAX_BULK_DELETE: usize = 50;
const BACKUP_RETENTION: usize = 3;
/// Snapshot coalescing window: a burst of mutations reuses a
/// snapshot younger than this instead of rotating retention away.
const BACKUP_COALESCE: Duration = Duration::from_secs(60);

pub const GOVERNANCE_GAP: &str = concat!(
    "per-key templates are not implemented yet; ",
    "the key was not created or changed"
);
pub const IMPORT_GAP: &str =
    "importing a caller-supplied key secret is not supported; create a key to mint one";

/// Pax round-2 warnings: the two state transitions that
/// silently change who can call `/v1` must say so in the API
/// response and the audit log (doctor mirrors the second).
/// The vendored dashboard ignores the `warning` field today;
/// surfacing it there is still owed (1a-iii kept the API + doctor + audit).
pub const WARN_AUTH_REOPENED: &str =
    "last key deleted: client-key auth is now OFF, /v1 is open without a key";
pub const WARN_NO_ACTIVE_KEY: &str = concat!(
    "no active key remains: enforcement stays on and /v1 ",
    "will 401 until a key is toggled on or created"
);

/// One keys outcome: HTTP status + JSON body (Go shapes).
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub status: u16,
    pub body: Value,
}

fn ok(body: Value) -> Outcome {
    Outcome { status: 200, body }
}

/// Go `handlerutil.WriteJSONError` envelope (same derivation as
/// `crate::dashboard::writes::error`).
fn error(status: u16, message: &str) -> Outcome {
    let (typ, code) = match status {
        400 => ("invalid_request_error", "bad_request"),
        401 => ("authentication_error", "invalid_api_key"),
        403 => ("permission_error", "forbidden"),
        404 => ("invalid_request_error", "model_not_found"),
        500 => ("server_error", "internal_server_error"),
        _ => ("invalid_request_error", ""),
    };
    let code = if code.is_empty() {
        status.to_string()
    } else {
        code.to_string()
    };
    Outcome {
        status,
        body: json!({"error": {"message": message, "type": typ, "code": code}}),
    }
}

fn gap(message: &str) -> Outcome {
    error(501, message)
}
