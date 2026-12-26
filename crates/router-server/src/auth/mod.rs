//! Dashboard login + bind revisit (unit 1a-iii).
//!
//! Ported shapes from 9router-go `internal/handlers/dashboard/
//! auth.go`, `setup.go`, `security.go`, `auth_totp.go` and
//! `internal/middleware/dashboard_auth.go` @ `82f140b` (recorded
//! with rust-anything; counts in `docs/PORTING.md`), with
//! Jayden/Pax-approved divergences:
//!
//! - Fresh installs default to login ON with the well-known
//!   default password `123456` (Jayden U1, as it was in
//!   9router-go), Argon2id-hashed at seed time with
//!   `password_changed = false`. The default is loopback-
//!   only in effect: a non-loopback bind is refused while
//!   it is unchanged, and doctor/settings/banner warn until
//!   the operator changes it. No setup wizard on fresh
//!   installs; the login form is the first screen.
//! - Existing installs are never locked out or surprised:
//!   decided on/off and any set password stay exactly as
//!   they were, and undecided + existing data (config/keys/
//!   activity present at first boot) stays login off. Only
//!   a genuinely fresh install (none of those at first
//!   boot) gets the default. CLI reset keeps its explicit
//!   behavior: clear the password, login off, revoke all —
//!   it does not restore the default.
//! - Passwords are Argon2id (OWASP `m=19456KiB, t=2, p=1`,
//!   PHC string), not Go's bcrypt. The hash lives only in
//!   `<data_dir>/auth.sqlite3`, never in `config.json`;
//!   legacy raw `requireLogin`/`password`/`tokenVersion` in
//!   config are ignored, doctor-warned and stripped on the
//!   next persist.
//! - Sessions are opaque 256-bit tokens, SHA-256 at rest,
//!   server-side revocable (logout / password change /
//!   require-login toggle / CLI reset all revoke immediately),
//!   not Go's JWT + tokenVersion epoch. Cookie `auth_token`,
//!   `HttpOnly; SameSite=Lax; Path=/`, `Max-Age` from
//!   `sessionTimeout` (15m/1h/24h/7d/never, default 24h),
//!   `Secure` only when `AUTH_COOKIE_SECURE=true` or a
//!   loopback peer asserts `x-forwarded-proto: https` (a
//!   forwarded header from a LAN peer is never trusted).
//! - A client API key never grants dashboard access and a
//!   dashboard session never grants `/v1` (Go's normal group
//!   admits client keys; decolua/9router JS sides with us).
//! - Failed-login backoff verifies first: the correct
//!   password always succeeds and clears the window (Go
//!   429s before verifying). Five failures in 60s per peer
//!   IP, then failed attempts answer 429 + `Retry-After`.
//!   Verification is semaphore-bounded (2 concurrent);
//!   excess attempts answer 429 without verifying.
//! - Forgotten password: local CLI only
//!   (`9router-rs auth reset-password`, local file access).
//!   There is no remote reset endpoint (404).
//! - Bind revisit: non-loopback binds only when requireLogin
//!   is on, a password is set and at least one active client
//!   key exists; otherwise refused naming each missing
//!   piece. No escape hatch. Hostnames are rejected (IP
//!   literals only). Plain HTTP on a LAN is sniffable; the
//!   start log and doctor say so and recommend a tunnel or
//!   TLS reverse proxy. No TLS is claimed.
//! - TOTP (T1 crypto+store, T2 endpoints+login): RFC 6238
//!   SHA-1/6/30s/±1 from Go, hardened — secret
//!   vault-sealed in `auth.sqlite3` (never plaintext, no
//!   fallback), sealed-unopenable fails closed (login
//!   503), replay counter makes codes single-use, pending
//!   setup expires in 10 minutes, backup codes hashed +
//!   atomically consumed, CLI reset clears all TOTP
//!   state. Setup requires login on with a changed
//!   password (Go allows arming under login-off/default);
//!   login verifies TOTP before backoff-clear, password
//!   rotation, or session issuance (Go records success
//!   and rotates first), failures share the login backoff
//!   bucket incl. enable/disable guessing, and
//!   enable/disable revoke other sessions (caller's
//!   kept). SSO / CLI-token remain named 501 gaps,
//!   auth-gated where Go always-protects them.
//!
//! Storage mirrors the keys store: separate
//! `<data_dir>/auth.sqlite3` (0600 pre-created, WAL,
//! `synchronous=FULL`, sidecars 0600), numbered 0600
//! `VACUUM INTO` backups (retention 3, 60s coalescing)
//! before credential mutations. A present-but-corrupt or
//! unreadable DB fails closed: dashboard + login answer
//! 503, `/health` stays 200, `/v1` is untouched. Audit rows
//! and logs carry counts/events only, never a password,
//! token or hash.

/// Session cookie name (Go parity).
pub const COOKIE_NAME: &str = "auth_token";
/// Password length bounds: Go setup minimum 8; the cap keeps
/// Argon2 input (and the 4KiB auth bodies) bounded.
pub const MIN_PASSWORD_LEN: usize = 8;
pub const MAX_PASSWORD_LEN: usize = 1024;
/// Auth POST body cap (Go setup `readSetupBody` 4KiB).
pub const MAX_AUTH_BODY: usize = 4096;
/// Live session cap; oldest evicted beyond this.
pub const MAX_SESSIONS: i64 = 64;
/// Failed-login backoff: threshold failures per window/IP.
pub const BACKOFF_THRESHOLD: usize = 5;
pub const BACKOFF_WINDOW_MS: i64 = 60_000;
const BACKOFF_MAX_IPS: usize = 1024;
const BACKUP_RETENTION: usize = 3;
const BACKUP_COALESCE: Duration = Duration::from_secs(60);

pub const RESET_HINT: &str = "Forgot password? Reset it locally: run `9router-rs auth reset-password` on the machine running 9router-rs.";
pub const WARN_REQUIRE_LOGIN_OFF: &str =
    "requireLogin is OFF: anyone who can reach the dashboard can use it without a password";
pub const WARN_SETUP_SKIPPED: &str = "password skipped: the dashboard has no login; set one in Settings > Security before exposing it beyond loopback";
/// Fresh-install default password (seeded hashed, never
/// stored or logged in plaintext).
pub const DEFAULT_PASSWORD: &str = "123456";
pub const WARN_DEFAULT_PASSWORD: &str = "default password still set (123456): change it in Settings > Security; non-loopback binds are refused until it is changed";
pub const SSO_GAP: &str = "SSO (OIDC/SAML) login is not implemented yet; password login only";

use std::time::Duration;

mod backoff;
mod bind;
mod gate;
mod password;
mod store;
mod totp;
mod view;

pub use backoff::{FailOutcome, LoginBackoff};
pub use bind::{
    PLAIN_HTTP_WARNING, bind_doctor_line, bind_verdict, cli_reset_password, doctor_line,
    legacy_config_auth_keys,
};
pub use gate::{
    RouteClass, classify, clear_cookie, cookie_secure, cookie_value, csrf_ok, session_cookie,
    session_ttl_ms,
};
pub use password::{hash_password, validate_new_password, verify_dummy, verify_password};
pub use store::{SetupState, Snapshot, Store, TotpState, fresh_install};
#[cfg(test)]
pub(crate) use totp::code as totp_code;
pub use totp::{TotpError, TotpSetup, TotpStatus};
pub use view::{recorded_shapes, status_view};

#[cfg(test)]
mod tests;
