use std::path::{Path, PathBuf};

use router_core::vault::Vault;

use super::password::{hash_password, hex, random_bytes};
use super::totp::store::read_totp;
use super::{BACKUP_COALESCE, BACKUP_RETENTION, DEFAULT_PASSWORD, MAX_SESSIONS};

/// Setup decision state. `Undecided` is the pre-1a-iii
/// upgrade state (and the fresh-install wizard state);
/// `fresh` on the snapshot separates the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupState {
    Undecided,
    Off,
    On,
}

impl SetupState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Undecided => "undecided",
            Self::Off => "off",
            Self::On => "on",
        }
    }
    pub(super) fn parse(text: &str) -> Self {
        match text {
            "off" => Self::Off,
            "on" => Self::On,
            _ => Self::Undecided,
        }
    }
}

/// One read of the auth singleton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub state: SetupState,
    /// No config/keys/activity existed at first boot.
    pub fresh: bool,
    pub has_password: bool,
    /// The operator has replaced the seeded default (or
    /// set a password themselves). Existing rows migrate
    /// to `true`: a pre-U1 password was operator-chosen.
    pub password_changed: bool,
    /// TOTP state: armed = flag set and a sealed secret
    /// present. Dormant while login is off; login
    /// enforces it (T2).
    pub totp: TotpState,
}

/// Whether the TOTP second factor is armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotpState {
    Disarmed,
    Armed,
}

impl Snapshot {
    /// What status/require-login report: on, or fresh and
    /// undecided (the SPA then bounces to the wizard).
    #[must_use]
    pub fn require_login(self) -> bool {
        self.state == SetupState::On
    }
    /// TOTP second factor armed.
    #[must_use]
    pub fn totp_enabled(self) -> bool {
        self.totp == TotpState::Armed
    }
    /// Seeded default password still in effect.
    #[must_use]
    pub fn default_password(self) -> bool {
        self.has_password && !self.password_changed
    }
    /// The gate demands a session only once login is on.
    /// Undecided existing installs stay open (no upgrade
    /// lockout); fresh installs seed login on, so the gate
    /// is closed from the first request.
    #[must_use]
    pub fn gate_requires_session(self) -> bool {
        self.state == SetupState::On
    }
    /// Dashboard-accessible without a session cookie.
    #[must_use]
    pub fn open_access(self) -> bool {
        self.state == SetupState::Off || (self.state == SetupState::Undecided && !self.fresh)
    }
}

/// Fresh-install test, evaluated before the server creates
/// keys/activity state: none of config, keys DB or activity
/// data may exist. Activity is sqlite-only; any `events-*`
/// file (unmigrated pre-J1 JSONL or `.migrated`) also
/// counts as existing activity data, never fresh.
#[must_use]
pub fn fresh_install(data_dir: &Path) -> bool {
    if data_dir.join("config.json").exists() || data_dir.join("keys.sqlite3").exists() {
        return false;
    }
    let activity = data_dir.join("activity");
    if activity.join("activity.sqlite3").exists() {
        return false;
    }
    match std::fs::read_dir(&activity) {
        Ok(entries) => !entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("events-")),
        Err(_) => true,
    }
}

fn set_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The auth store: one SQLite connection under the caller's
/// mutex (keys/activity pattern). Reads hit the DB every
/// request, so the CLI reset and revocations apply to a
/// running server on the next request.
pub struct Store {
    pub(super) conn: rusqlite::Connection,
    pub(super) path: PathBuf,
    /// Seals/opens the TOTP secret (T1). Built from env at
    /// open; the `.env` master is auto-generated on first
    /// serve, so sealing is available in the normal path.
    pub(super) vault: Vault,
}

impl Store {
    #[must_use]
    pub fn db_path(data_dir: &Path) -> PathBuf {
        data_dir.join("auth.sqlite3")
    }

    /// Open (creating 0600 first) and apply the additive
    /// schema; seed the undecided singleton on first open.
    /// `fresh_hint` is the caller's pre-creation
    /// [`fresh_install`] reading (the server computes it
    /// before opening keys/activity); `None` computes it
    /// here (CLI paths, where existing data is already
    /// on disk and reads as existing).
    ///
    /// # Errors
    /// When the data directory cannot be created, an existing DB file is
    /// present but not owner-readable/writable (refused, never repaired),
    /// creating the 0600 file fails, SQLite cannot open the file or apply
    /// the schema/migration/seed insert, or seeding the fresh-install
    /// default password fails (Argon2 hashing or its update).
    pub fn open(data_dir: &Path, fresh_hint: Option<bool>) -> Result<Self, String> {
        Self::open_with_vault(data_dir, fresh_hint, Vault::from_env())
    }

    /// [`Store::open`] with an explicit vault (tests, and
    /// callers that already resolved the master key).
    ///
    /// # Errors
    /// Same as [`Store::open`].
    pub(crate) fn open_with_vault(
        data_dir: &Path,
        fresh_hint: Option<bool>,
        vault: Vault,
    ) -> Result<Self, String> {
        let path = Self::db_path(data_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if path.exists() {
            // Present but owner-unreadable/unwritable is a
            // corrupt-state signal, not a permission to
            // repair (keys pattern).
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(&path)
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode();
                if mode & 0o600 != 0o600 {
                    return Err(format!(
                        "auth database {} is present but not owner-readable/writable (mode {:o})",
                        path.display(),
                        mode & 0o777
                    ));
                }
            }
        } else {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            options.open(&path).map_err(|e| e.to_string())?;
        }
        set_0600(&path);
        let conn = rusqlite::Connection::open(&path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; \
             PRAGMA busy_timeout=5000; \
             PRAGMA synchronous=FULL; \
             CREATE TABLE IF NOT EXISTS dashboard_auth (\
               id INTEGER PRIMARY KEY CHECK (id = 1), \
               setup_state TEXT NOT NULL DEFAULT 'undecided', \
               fresh INTEGER NOT NULL DEFAULT 0, \
               password_hash TEXT, \
               password_changed INTEGER NOT NULL DEFAULT 1, \
               updated_ms INTEGER NOT NULL DEFAULT 0); \
             CREATE TABLE IF NOT EXISTS sessions (\
               token_hash TEXT PRIMARY KEY, \
               created_ms INTEGER NOT NULL, \
               expires_ms INTEGER, \
               last_seen_ms INTEGER NOT NULL, \
               revoked INTEGER NOT NULL DEFAULT 0); \
             CREATE TABLE IF NOT EXISTS auth_audit (\
               id INTEGER PRIMARY KEY AUTOINCREMENT, \
               ts_ms INTEGER NOT NULL, \
               event TEXT NOT NULL, \
               detail TEXT NOT NULL DEFAULT ''); \
             CREATE TABLE IF NOT EXISTS totp_backup_codes (\
               hash TEXT PRIMARY KEY, \
               pending INTEGER NOT NULL);",
        )
        .map_err(|e| e.to_string())?;
        set_0600(&path.with_extension("sqlite3-wal"));
        set_0600(&path.with_extension("sqlite3-shm"));
        // Additive migration for pre-U1 stores: existing
        // passwords were operator-chosen, so the column
        // defaults to changed=1 and nobody is flagged (or
        // bind-refused) for a password they set themselves.
        let columns: Vec<String> = conn
            .prepare("PRAGMA table_info(dashboard_auth)")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(1))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| e.to_string())?;
        // T1 TOTP columns ride the same additive pattern;
        // the sealed secret pair promotes verbatim from
        // pending to active on enable.
        for (name, decl) in [
            ("password_changed", "INTEGER NOT NULL DEFAULT 1"),
            ("totp_enabled", "INTEGER NOT NULL DEFAULT 0"),
            ("totp_secret_wrapped", "TEXT"),
            ("totp_secret_cipher", "TEXT"),
            ("totp_pending_wrapped", "TEXT"),
            ("totp_pending_cipher", "TEXT"),
            ("totp_pending_created_ms", "INTEGER"),
            ("totp_created_ms", "INTEGER"),
            ("totp_last_counter", "INTEGER NOT NULL DEFAULT -1"),
        ] {
            if !columns.iter().any(|c| c == name) {
                conn.execute_batch(&format!(
                    "ALTER TABLE dashboard_auth ADD COLUMN {name} {decl}"
                ))
                .map_err(|e| e.to_string())?;
            }
        }
        let fresh = fresh_hint.unwrap_or_else(|| fresh_install(data_dir));
        conn.execute(
            "INSERT OR IGNORE INTO dashboard_auth (id, setup_state, fresh) \
             VALUES (1, 'undecided', ?1)",
            [i64::from(fresh)],
        )
        .map_err(|e| e.to_string())?;
        let store = Self { conn, path, vault };
        store.seed_fresh_default()?;
        Ok(store)
    }

    /// Fresh-install default (U1): undecided + fresh + no
    /// password seeds login ON with the hashed default
    /// password and `password_changed = 0`. Any decided
    /// state, any existing password, and undecided
    /// existing installs are left exactly as they are.
    fn seed_fresh_default(&self) -> Result<(), String> {
        let snapshot = self.snapshot()?;
        if snapshot.state != SetupState::Undecided || !snapshot.fresh || snapshot.has_password {
            return Ok(());
        }
        let hash = hash_password(DEFAULT_PASSWORD)?;
        let changed = self
            .conn
            .execute(
                "UPDATE dashboard_auth SET setup_state = 'on', \
                 password_hash = ?1, password_changed = 0 \
                 WHERE id = 1 AND setup_state = 'undecided' \
                 AND password_hash IS NULL",
                [hash],
            )
            .map_err(|e| e.to_string())?;
        if changed > 0 {
            self.audit(0, "default-password-seeded", "fresh install");
        }
        Ok(())
    }

    /// Read-only snapshot for doctor/bind: an absent DB is
    /// the undecided state (fresh computed from data
    /// presence); a present-but-unreadable DB is an error,
    /// never silently undecided.
    ///
    /// # Errors
    /// When a DB file exists but SQLite cannot open it read-only or the
    /// singleton row cannot be read (missing table/row, wrong column
    /// types). An absent DB is not an error; it reports the state first
    /// serve will seed.
    pub fn snapshot_at(data_dir: &Path) -> Result<Snapshot, String> {
        let path = Self::db_path(data_dir);
        if !path.exists() {
            // Absent store: report what first serve will
            // seed — fresh gets login on + default password
            // (so bind verdicts refuse LAN before seeding),
            // existing stays undecided/off.
            let fresh = fresh_install(data_dir);
            return Ok(Snapshot {
                state: if fresh {
                    SetupState::On
                } else {
                    SetupState::Undecided
                },
                fresh,
                has_password: fresh,
                password_changed: !fresh,
                totp: TotpState::Disarmed,
            });
        }
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| e.to_string())?;
        let _ = conn.execute_batch("PRAGMA busy_timeout=5000;");
        read_snapshot(&conn)
    }

    /// Current auth snapshot from the open store.
    ///
    /// # Errors
    /// When the singleton row cannot be read from SQLite (missing
    /// table/row or wrong column types); the message is the SQLite error.
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        read_snapshot(&self.conn)
    }

    /// Stored password hash, `None` when unset or blank.
    ///
    /// # Errors
    /// When the singleton row cannot be read from SQLite (missing
    /// table/row or a non-text stored value).
    pub fn password_hash(&self) -> Result<Option<String>, String> {
        self.conn
            .query_row(
                "SELECT password_hash FROM dashboard_auth WHERE id = 1",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .map(|hash| hash.filter(|h| !h.is_empty()))
            .map_err(|e| e.to_string())
    }

    pub(super) fn backup(&self) -> Result<(), String> {
        let bak = |n: usize| self.path.with_extension(format!("sqlite3.bak.{n}"));
        if let Ok(meta) = std::fs::metadata(bak(1))
            && let Ok(modified) = meta.modified()
            && modified.elapsed().is_ok_and(|age| age < BACKUP_COALESCE)
        {
            return Ok(());
        }
        let _ = std::fs::remove_file(bak(BACKUP_RETENTION));
        for n in (1..BACKUP_RETENTION).rev() {
            let _ = std::fs::rename(bak(n), bak(n + 1));
        }
        let dest = bak(1);
        let _ = std::fs::remove_file(&dest);
        self.conn
            .execute("VACUUM INTO ?1", [dest.to_string_lossy().as_ref()])
            .map_err(|e| format!("auth backup failed: {e}"))?;
        set_0600(&dest);
        Ok(())
    }

    pub(super) fn audit(&self, now_ms: i64, event: &str, detail: &str) {
        let _ = self.conn.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, ?2, ?3)",
            rusqlite::params![now_ms, event, detail],
        );
        // Counts/events only; never a password/token/hash.
        tracing::info!(event, detail, "dashboard auth audit");
    }

    fn revoke_all_sessions(&self) -> i64 {
        self.conn
            .execute("DELETE FROM sessions", [])
            .map_or(0, |n| i64::try_from(n).unwrap_or(i64::MAX))
    }

    /// Setup decision, single-winner: the conditional update
    /// only lands from `undecided` inside `BEGIN IMMEDIATE`,
    /// so concurrent setup POSTs produce exactly one winner;
    /// losers get `Ok(false)` and no session. Prior sessions
    /// (auto-issued while open) are revoked either way the
    /// winner lands.
    ///
    /// # Errors
    /// When the pre-write backup (`VACUUM INTO`) fails, or any step of the
    /// immediate transaction fails in SQLite: reading the conditional
    /// update, revoking sessions, writing the audit row, or committing.
    /// Losing the setup race is `Ok(false)`, not an error.
    pub fn setup_decide(
        &mut self,
        password_hash: Option<&str>,
        now_ms: i64,
    ) -> Result<bool, String> {
        self.backup()?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let state = if password_hash.is_some() {
            SetupState::On
        } else {
            SetupState::Off
        };
        let changed = tx
            .execute(
                "UPDATE dashboard_auth SET setup_state = ?1, password_hash = ?2, \
                 password_changed = 1, updated_ms = ?3 \
                 WHERE id = 1 AND setup_state = 'undecided'",
                rusqlite::params![state.as_str(), password_hash, now_ms],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Ok(false);
        }
        let revoked = tx
            .execute("DELETE FROM sessions", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                now_ms,
                if password_hash.is_some() {
                    "setup-password"
                } else {
                    "setup-skip"
                },
                format!("revoked_sessions={revoked}")
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        tracing::info!(
            event = if password_hash.is_some() {
                "setup-password"
            } else {
                "setup-skip"
            },
            revoked_sessions = revoked,
            "dashboard auth audit"
        );
        Ok(true)
    }

    /// Store a new password hash and revoke every session
    /// (the caller re-issues its own cookie). `require`
    /// decides the login state; `None` keeps it, except a
    /// first-ever set (no prior hash) decides `On` — from
    /// undecided or from a setup skip alike.
    ///
    /// # Errors
    /// When the pre-write backup fails, the current snapshot cannot be
    /// read, or the SQLite update storing the new hash/state fails.
    /// Session revocation and audit after the update are best-effort.
    pub fn set_password(
        &mut self,
        password_hash: &str,
        require: Option<bool>,
        now_ms: i64,
    ) -> Result<(), String> {
        self.backup()?;
        let current = self.snapshot()?;
        let state = match require {
            Some(true) => SetupState::On,
            Some(false) => SetupState::Off,
            None if !current.has_password => SetupState::On,
            None => current.state,
        };
        self.conn
            .execute(
                "UPDATE dashboard_auth SET setup_state = ?1, password_hash = ?2, \
                 password_changed = 1, updated_ms = ?3 WHERE id = 1",
                rusqlite::params![state.as_str(), password_hash, now_ms],
            )
            .map_err(|e| e.to_string())?;
        let revoked = self.revoke_all_sessions();
        self.audit(
            now_ms,
            "password-change",
            &format!("state={} revoked_sessions={revoked}", state.as_str()),
        );
        Ok(())
    }

    /// Require-login toggle. Both directions revoke every
    /// session: turning off must not leave a cookie that
    /// silently re-authenticates later, and turning on must
    /// kill auto-issued open-access sessions (the caller
    /// gets a fresh cookie from the handler).
    ///
    /// # Errors
    /// When the pre-write backup fails or the SQLite update of
    /// `setup_state` fails; sessions are revoked only after that update
    /// lands, so an error leaves the prior login state in force.
    pub fn set_require_login(&mut self, on: bool, now_ms: i64) -> Result<(), String> {
        self.backup()?;
        let state = if on { SetupState::On } else { SetupState::Off };
        self.conn
            .execute(
                "UPDATE dashboard_auth SET setup_state = ?1, updated_ms = ?2 WHERE id = 1",
                rusqlite::params![state.as_str(), now_ms],
            )
            .map_err(|e| e.to_string())?;
        let revoked = self.revoke_all_sessions();
        self.audit(
            now_ms,
            if on {
                "require-login-on"
            } else {
                "require-login-off"
            },
            &format!("revoked_sessions={revoked}"),
        );
        Ok(())
    }

    /// CLI reset: clear the hash, decide login off, revoke
    /// every session, and clear all TOTP state (the
    /// lost-authenticator + lost-backup-codes recovery;
    /// local file access is already total compromise of
    /// this DB). Returns revoked session count.
    ///
    /// # Errors
    /// When the pre-write backup fails or any step of the
    /// immediate transaction fails in SQLite; nothing is
    /// cleared then.
    pub fn reset_password(&mut self, now_ms: i64) -> Result<i64, String> {
        self.backup()?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let row = read_totp(&tx)?;
        let totp_cleared = row.active() || row.pending_wrapped.is_some();
        tx.execute(
            "UPDATE dashboard_auth SET setup_state = 'off', password_hash = NULL, \
             password_changed = 1, updated_ms = ?1, totp_enabled = 0, \
             totp_secret_wrapped = NULL, totp_secret_cipher = NULL, \
             totp_pending_wrapped = NULL, totp_pending_cipher = NULL, \
             totp_pending_created_ms = NULL, totp_created_ms = NULL, \
             totp_last_counter = -1 WHERE id = 1",
            [now_ms],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM totp_backup_codes", [])
            .map_err(|e| e.to_string())?;
        let revoked = tx
            .execute("DELETE FROM sessions", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                now_ms,
                "cli-reset-password",
                format!(
                    "revoked_sessions={revoked} totp_cleared={}",
                    i64::from(totp_cleared)
                )
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        tracing::info!(
            event = "cli-reset-password",
            revoked_sessions = revoked,
            totp_cleared,
            "dashboard auth audit"
        );
        Ok(i64::try_from(revoked).unwrap_or(i64::MAX))
    }

    /// Mint a session; returns the bearer token (only its
    /// SHA-256 is stored). Expired rows prune first; beyond
    /// [`MAX_SESSIONS`] the oldest are evicted.
    ///
    /// # Errors
    /// When `/dev/urandom` cannot supply the 32 token bytes, or inserting
    /// the session row fails in SQLite. Pruning expired/revoked rows and
    /// evicting beyond [`MAX_SESSIONS`] are best-effort and never error.
    pub fn create_session(&mut self, now_ms: i64, ttl_ms: Option<i64>) -> Result<String, String> {
        let token = hex(&random_bytes::<32>().map_err(|e| e.to_string())?);
        let hash = router_core::sha256::hex_digest(token.as_bytes());
        let _ = self.conn.execute(
            "DELETE FROM sessions WHERE revoked != 0 OR \
             (expires_ms IS NOT NULL AND expires_ms <= ?1)",
            [now_ms],
        );
        self.conn
            .execute(
                "INSERT INTO sessions (token_hash, created_ms, expires_ms, last_seen_ms) \
                 VALUES (?1, ?2, ?3, ?2)",
                rusqlite::params![hash, now_ms, ttl_ms.map(|ttl| now_ms + ttl)],
            )
            .map_err(|e| e.to_string())?;
        let _ = self.conn.execute(
            "DELETE FROM sessions WHERE token_hash IN \
             (SELECT token_hash FROM sessions ORDER BY created_ms DESC, rowid DESC \
              LIMIT -1 OFFSET ?1)",
            [MAX_SESSIONS],
        );
        Ok(token)
    }

    /// Per-request session check against the DB (revocation
    /// is immediate; no cache). `last_seen` writes at most
    /// once a minute per session.
    pub fn session_valid(&self, token: &str, now_ms: i64) -> bool {
        if token.is_empty() || token.len() > 128 {
            return false;
        }
        let hash = router_core::sha256::hex_digest(token.as_bytes());
        let row = self.conn.query_row(
            "SELECT expires_ms, last_seen_ms, revoked FROM sessions WHERE token_hash = ?1",
            [&hash],
            |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        );
        let Ok((expires, last_seen, revoked)) = row else {
            return false;
        };
        if revoked != 0 || expires.is_some_and(|expires| expires <= now_ms) {
            let _ = self
                .conn
                .execute("DELETE FROM sessions WHERE token_hash = ?1", [&hash]);
            return false;
        }
        if now_ms - last_seen >= 60_000 {
            let _ = self.conn.execute(
                "UPDATE sessions SET last_seen_ms = ?1 WHERE token_hash = ?2",
                rusqlite::params![now_ms, hash],
            );
        }
        true
    }

    /// Replace the sealing vault (vault rotation syncs the
    /// auth store so new TOTP setups seal under the new
    /// master; the rotated vault still opens old material
    /// via its previous key).
    pub fn set_vault(&mut self, vault: Vault) {
        self.vault = vault;
    }

    /// Counts/events-only audit row from the route layer
    /// (TOTP login failures); never secret material.
    pub fn record_audit(&self, now_ms: i64, event: &str, detail: &str) {
        self.audit(now_ms, event, detail);
    }

    /// Revoke every session except the caller's (TOTP
    /// enable/disable: other browsers must re-prove both
    /// factors; the operator who just proved a code stays).
    pub fn revoke_other_sessions(&self, keep_token: &str) -> i64 {
        let hash = router_core::sha256::hex_digest(keep_token.as_bytes());
        self.conn
            .execute("DELETE FROM sessions WHERE token_hash != ?1", [&hash])
            .map_or(0, |n| i64::try_from(n).unwrap_or(i64::MAX))
    }

    pub fn delete_session(&self, token: &str) -> bool {
        let hash = router_core::sha256::hex_digest(token.as_bytes());
        self.conn
            .execute("DELETE FROM sessions WHERE token_hash = ?1", [&hash])
            .is_ok_and(|n| n > 0)
    }

    pub fn session_count(&self, now_ms: i64) -> i64 {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE revoked = 0 AND \
                 (expires_ms IS NULL OR expires_ms > ?1)",
                [now_ms],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }
}

fn read_snapshot(conn: &rusqlite::Connection) -> Result<Snapshot, String> {
    // `password_changed` / TOTP columns may be absent in a
    // pre-migration store opened read-only (doctor/bind);
    // operator-chosen passwords count as changed there and
    // TOTP counts as disarmed.
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(dashboard_auth)")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap_or_default();
    let has = |name: &str| columns.iter().any(|c| c == name);
    let changed_expr = if has("password_changed") {
        "password_changed"
    } else {
        "1"
    };
    let totp_expr = if has("totp_enabled") && has("totp_secret_wrapped") {
        "totp_enabled != 0 AND totp_secret_wrapped IS NOT NULL \
         AND totp_secret_wrapped != '' AND totp_secret_cipher IS NOT NULL \
         AND totp_secret_cipher != ''"
    } else {
        "0"
    };
    conn.query_row(
        &format!(
            "SELECT setup_state, fresh, password_hash, {changed_expr}, {totp_expr} \
             FROM dashboard_auth WHERE id = 1"
        ),
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        },
    )
    .map(|(state, fresh, hash, changed, totp)| Snapshot {
        state: SetupState::parse(&state),
        fresh: fresh != 0,
        has_password: hash.is_some_and(|h| !h.is_empty()),
        password_changed: changed != 0,
        totp: if totp != 0 {
            TotpState::Armed
        } else {
            TotpState::Disarmed
        },
    })
    .map_err(|e| e.to_string())
}
