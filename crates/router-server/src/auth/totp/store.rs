//! TOTP store half (T1): sealed-secret persistence in
//! `auth.sqlite3`, backup-code table, replay counter,
//! pending expiry. Split from `store.rs` for the 800-line
//! cap; same `Store`, same mutex, reads hit the DB every
//! request so enable/disable/consume apply next-request.
//! Fail-closed throughout: an unopenable sealed secret is
//! an error, never a silent disable (Go divergence).

use super::super::store::Store;
use super::{PENDING_TTL_MS, looks_like_backup, otpauth_url, verify};
use super::{TotpError, TotpSetup, TotpStatus};
use super::{backup_hash, ct_eq, generate_backup_codes, generate_secret};

impl Store {
    // ---------- TOTP second factor (T1 store half) ----------

    /// Current TOTP status for the GET handler / doctor.
    ///
    /// # Errors
    /// When the singleton or backup-code count cannot be
    /// read from SQLite.
    pub fn totp_status(&self, now_ms: i64) -> Result<TotpStatus, String> {
        let row = read_totp(&self.conn)?;
        let remaining = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM totp_backup_codes WHERE pending = 0",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(TotpStatus {
            // Flag truth: an armed-but-corrupt pair still
            // reports enabled (login fails closed on it).
            enabled: row.enabled,
            backup_codes_remaining: remaining,
            has_pending_setup: row.pending_fresh(now_ms),
        })
    }

    /// Setup step 1: mint a pending secret + backup codes,
    /// seal the secret, replace any prior pending state.
    /// Nothing is enforced until [`Store::totp_enable`]
    /// proves a code. The plaintext secret/codes exist only
    /// in the returned value (shown once by T2).
    ///
    /// # Errors
    /// [`TotpError::AlreadyEnabled`] when TOTP is active
    /// (Go exact); [`TotpError::Unavailable`] when no usable
    /// master key can seal — never a plaintext fallback;
    /// [`TotpError::Store`] on backup/SQLite failure.
    pub fn totp_start_setup(&mut self, now_ms: i64) -> Result<TotpSetup, TotpError> {
        let row = read_totp(&self.conn).map_err(TotpError::Store)?;
        if row.enabled {
            return Err(TotpError::AlreadyEnabled);
        }
        let secret = generate_secret().map_err(TotpError::Store)?;
        let backup_codes = generate_backup_codes().map_err(TotpError::Store)?;
        let (wrapped, cipher) = self.vault.seal(&secret).map_err(|_| {
            TotpError::Unavailable(
                "TOTP setup unavailable: no usable master key to seal the secret; \
                 check ROUTER_MASTER_KEY in the data-dir .env"
                    .to_string(),
            )
        })?;
        self.backup().map_err(TotpError::Store)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| TotpError::Store(e.to_string()))?;
        tx.execute(
            "UPDATE dashboard_auth SET totp_pending_wrapped = ?1, \
             totp_pending_cipher = ?2, totp_pending_created_ms = ?3 \
             WHERE id = 1",
            rusqlite::params![wrapped, cipher, now_ms],
        )
        .map_err(|e| TotpError::Store(e.to_string()))?;
        tx.execute("DELETE FROM totp_backup_codes WHERE pending = 1", [])
            .map_err(|e| TotpError::Store(e.to_string()))?;
        for code in &backup_codes {
            tx.execute(
                "INSERT INTO totp_backup_codes (hash, pending) VALUES (?1, 1)",
                [backup_hash(code)],
            )
            .map_err(|e| TotpError::Store(e.to_string()))?;
        }
        tx.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, 'totp-setup', '')",
            [now_ms],
        )
        .map_err(|e| TotpError::Store(e.to_string()))?;
        tx.commit().map_err(|e| TotpError::Store(e.to_string()))?;
        tracing::info!(event = "totp-setup", "dashboard auth audit");
        Ok(TotpSetup {
            otpauth_url: otpauth_url(&secret),
            secret,
            backup_codes,
        })
    }

    /// Open a sealed secret pair, fail-closed: an
    /// unopenable secret is an error (T2 answers 503),
    /// never Go's silent disable. Audits counts only.
    fn totp_unreadable(&self, now_ms: i64) -> String {
        self.audit(now_ms, "totp-unreadable", "");
        "TOTP state is unreadable: the sealed secret cannot be opened \
         (master key missing, wrong, or partial sealed pair); recover \
         locally with `9router-rs auth reset-password`"
            .to_string()
    }

    fn totp_open(&self, wrapped: &str, cipher: &str, now_ms: i64) -> Result<String, String> {
        self.vault
            .open(wrapped, cipher)
            .map_err(|_| self.totp_unreadable(now_ms))
    }

    /// Setup step 2: a valid code against the pending
    /// secret promotes it (sealed pair verbatim) and its
    /// backup hashes, seeding the replay counter with the
    /// enable code's counter so that code cannot log in.
    /// Expired pending state is cleared and refused.
    ///
    /// # Errors
    /// When the sealed pending secret cannot be opened
    /// (fail closed) or SQLite fails. A wrong/expired code
    /// or no pending setup is `Ok(false)`, not an error.
    pub fn totp_enable(&mut self, code: &str, now_ms: i64) -> Result<bool, String> {
        let row = read_totp(&self.conn)?;
        if row.enabled && !row.active() {
            return Err(self.totp_unreadable(now_ms));
        }
        if row.active() {
            return Ok(false);
        }
        if row.pending_partial() {
            return Err(self.totp_unreadable(now_ms));
        }
        let (Some(wrapped), Some(cipher)) = (&row.pending_wrapped, &row.pending_cipher) else {
            return Ok(false);
        };
        if !row.pending_fresh(now_ms) {
            self.clear_pending()?;
            return Ok(false);
        }
        let secret = self.totp_open(wrapped, cipher, now_ms)?;
        let Some(counter) = verify(&secret, code, now_ms) else {
            return Ok(false);
        };
        self.backup()?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        // Guard on the exact pending pair read above: a
        // racing setup/reset makes this land zero rows.
        let changed = tx
            .execute(
                "UPDATE dashboard_auth SET totp_enabled = 1, \
                 totp_secret_wrapped = totp_pending_wrapped, \
                 totp_secret_cipher = totp_pending_cipher, \
                 totp_pending_wrapped = NULL, totp_pending_cipher = NULL, \
                 totp_pending_created_ms = NULL, totp_created_ms = ?1, \
                 totp_last_counter = ?2 \
                 WHERE id = 1 AND totp_enabled = 0 \
                 AND totp_pending_wrapped = ?3 AND totp_pending_cipher = ?4",
                rusqlite::params![now_ms, counter, wrapped, cipher],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute("DELETE FROM totp_backup_codes WHERE pending = 0", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE totp_backup_codes SET pending = 0 WHERE pending = 1",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, 'totp-enable', '')",
            [now_ms],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        tracing::info!(event = "totp-enable", "dashboard auth audit");
        Ok(true)
    }

    /// Whether an armed/pending sealed secret opens under
    /// the current vault (doctor line; no audit, no
    /// plaintext leaves). `true` when nothing is sealed.
    #[must_use]
    pub fn totp_secret_openable(&self) -> bool {
        let Ok(row) = read_totp(&self.conn) else {
            return false;
        };
        if (row.enabled && !row.active()) || row.pending_partial() {
            return false;
        }
        let pair = if row.active() {
            Some(row.sealed())
        } else {
            match (&row.pending_wrapped, &row.pending_cipher) {
                (Some(wrapped), Some(cipher)) if !wrapped.is_empty() && !cipher.is_empty() => {
                    Some((wrapped.as_str(), cipher.as_str()))
                }
                _ => None,
            }
        };
        pair.is_none_or(|(wrapped, cipher)| self.vault.open(wrapped, cipher).is_ok())
    }

    fn clear_pending(&self) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE dashboard_auth SET totp_pending_wrapped = NULL, \
                 totp_pending_cipher = NULL, totp_pending_created_ms = NULL \
                 WHERE id = 1",
                [],
            )
            .map_err(|e| e.to_string())?;
        self.conn
            .execute("DELETE FROM totp_backup_codes WHERE pending = 1", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Login second-factor check (T2 calls this only after
    /// the password verifies and TOTP is armed). Backup
    /// codes consume atomically (single-use even under a
    /// race: the delete must land exactly one row); TOTP
    /// codes must beat the replay counter, persisted with
    /// the same atomic guard.
    ///
    /// # Errors
    /// When the sealed secret cannot be opened (fail
    /// closed) or SQLite fails. Wrong/replayed/consumed
    /// codes and a disarmed factor are `Ok(false)`.
    pub fn totp_verify_login(&mut self, code: &str, now_ms: i64) -> Result<bool, String> {
        let row = read_totp(&self.conn)?;
        if row.enabled && !row.active() {
            // Armed flag with a partial/missing sealed
            // pair: fail closed (503), never disarm.
            return Err(self.totp_unreadable(now_ms));
        }
        if !row.active() || code.trim().is_empty() {
            return Ok(false);
        }
        if looks_like_backup(code) {
            return self.consume_backup(code, now_ms);
        }
        let (wrapped, cipher) = row.sealed();
        let secret = self.totp_open(wrapped, cipher, now_ms)?;
        let Some(counter) = verify(&secret, code, now_ms) else {
            return Ok(false);
        };
        if counter <= row.last_counter {
            return Ok(false);
        }
        let changed = self
            .conn
            .execute(
                "UPDATE dashboard_auth SET totp_last_counter = ?1 \
                 WHERE id = 1 AND totp_enabled = 1 AND totp_last_counter < ?1",
                [counter],
            )
            .map_err(|e| e.to_string())?;
        if changed == 1 {
            self.audit(now_ms, "totp-login-ok", "");
        }
        Ok(changed == 1)
    }

    fn consume_backup(&self, code: &str, now_ms: i64) -> Result<bool, String> {
        let hash = backup_hash(code);
        // Compare every active hash without early exit,
        // then let the atomic delete arbitrate single-use.
        let hashes: Vec<String> = self
            .conn
            .prepare("SELECT hash FROM totp_backup_codes WHERE pending = 0")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| e.to_string())?;
        let matched = hashes.iter().fold(false, |acc, stored| {
            acc | ct_eq(stored.as_bytes(), hash.as_bytes())
        });
        if !matched {
            return Ok(false);
        }
        let deleted = self
            .conn
            .execute(
                "DELETE FROM totp_backup_codes WHERE hash = ?1 AND pending = 0",
                [&hash],
            )
            .map_err(|e| e.to_string())?;
        if deleted == 1 {
            self.audit(now_ms, "totp-backup-consumed", "");
            return Ok(true);
        }
        Ok(false)
    }

    /// Disable with an authenticator code (replay-checked)
    /// or a backup code; success wipes every TOTP column
    /// and backup row. Not-enabled answers `Ok(false)`
    /// (Go: no state oracle).
    ///
    /// # Errors
    /// When the sealed secret cannot be opened (fail
    /// closed) or SQLite fails.
    pub fn totp_disable(&mut self, code: &str, now_ms: i64) -> Result<bool, String> {
        let row = read_totp(&self.conn)?;
        if row.enabled && !row.active() {
            return Err(self.totp_unreadable(now_ms));
        }
        if !row.active() {
            return Ok(false);
        }
        let (wrapped, cipher) = row.sealed();
        let secret = self.totp_open(wrapped, cipher, now_ms)?;
        let code_ok =
            verify(&secret, code, now_ms).is_some_and(|counter| counter > row.last_counter);
        let backup_ok = !code_ok && looks_like_backup(code) && {
            let hash = backup_hash(code);
            self.conn
                .query_row(
                    "SELECT COUNT(*) FROM totp_backup_codes \
                     WHERE pending = 0 AND hash = ?1",
                    [&hash],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| e.to_string())?
                > 0
        };
        if !code_ok && !backup_ok {
            return Ok(false);
        }
        self.backup()?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let changed = tx
            .execute(
                "UPDATE dashboard_auth SET totp_enabled = 0, \
                 totp_secret_wrapped = NULL, totp_secret_cipher = NULL, \
                 totp_pending_wrapped = NULL, totp_pending_cipher = NULL, \
                 totp_pending_created_ms = NULL, totp_created_ms = NULL, \
                 totp_last_counter = -1 \
                 WHERE id = 1 AND totp_enabled = 1",
                [],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute("DELETE FROM totp_backup_codes", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, 'totp-disable', '')",
            [now_ms],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        tracing::info!(event = "totp-disable", "dashboard auth audit");
        Ok(true)
    }

    /// Complete sealed TOTP pairs held (vault status):
    /// armed secret + pending setup.
    #[must_use]
    pub fn totp_sealed_count(&self) -> usize {
        let Ok(row) = read_totp(&self.conn) else {
            return 0;
        };
        let complete = |wrapped: &Option<String>, cipher: &Option<String>| {
            wrapped.as_deref().is_some_and(|w| !w.is_empty())
                && cipher.as_deref().is_some_and(|c| !c.is_empty())
        };
        usize::from(complete(&row.wrapped, &row.cipher))
            + usize::from(complete(&row.pending_wrapped, &row.pending_cipher))
    }

    /// Rewrap the armed + pending sealed secrets under
    /// `new_key` (vault rotate). Returns (rewrapped,
    /// failures); partial/unopenable pairs are named
    /// failures left byte-identical — rotation never
    /// silently skips the second factor and orphans it
    /// under the retired master.
    pub fn rewrap_totp(&mut self, new_key: [u8; 32]) -> (usize, Vec<String>) {
        let Ok(row) = read_totp(&self.conn) else {
            return (0, vec!["totp: auth store unavailable".to_string()]);
        };
        let pairs: [(&str, &str, &Option<String>, &Option<String>); 2] = [
            (
                "totp secret",
                "totp_secret_wrapped",
                &row.wrapped,
                &row.cipher,
            ),
            (
                "totp pending secret",
                "totp_pending_wrapped",
                &row.pending_wrapped,
                &row.pending_cipher,
            ),
        ];
        let mut failures = Vec::new();
        let mut moves: Vec<(&str, String)> = Vec::new();
        for (label, column, wrapped, cipher) in pairs {
            let wrapped = wrapped.as_deref().unwrap_or_default();
            let cipher = cipher.as_deref().unwrap_or_default();
            match (wrapped.is_empty(), cipher.is_empty()) {
                (true, true) => {}
                (true, false) | (false, true) => {
                    failures.push(format!("{label}: partial sealed pair"));
                }
                (false, false) => match self.vault.rewrap(wrapped, &new_key) {
                    Ok(next) => moves.push((column, next)),
                    Err(_) => failures.push(format!("{label}: cannot open sealed secret")),
                },
            }
        }
        if row.enabled
            && row.wrapped.as_deref().is_none_or(str::is_empty)
            && row.cipher.as_deref().is_none_or(str::is_empty)
        {
            failures.push("totp secret: armed but sealed pair missing".to_string());
        }
        if moves.is_empty() {
            return (0, failures);
        }
        if self.backup().is_err() {
            failures.push("totp: backup before rewrap failed".to_string());
            return (0, failures);
        }
        let mut rewrapped = 0;
        for (column, next) in moves {
            // Column names are the static pair list above.
            if self
                .conn
                .execute(
                    &format!("UPDATE dashboard_auth SET {column} = ?1 WHERE id = 1"),
                    [next],
                )
                .is_ok()
            {
                rewrapped += 1;
            } else {
                failures.push(format!("totp {column}: update failed"));
            }
        }
        (rewrapped, failures)
    }

    /// Wipe all TOTP state unconditionally (recovery
    /// plumbing; CLI reset does the same inside its own
    /// transaction). Returns whether anything was armed
    /// or pending.
    ///
    /// # Errors
    /// When the pre-write backup or the SQLite wipe fails.
    pub fn totp_clear(&mut self, now_ms: i64) -> Result<bool, String> {
        self.backup()?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let row = read_totp(&tx)?;
        let cleared = row.active() || row.pending_wrapped.is_some();
        tx.execute(
            "UPDATE dashboard_auth SET totp_enabled = 0, \
             totp_secret_wrapped = NULL, totp_secret_cipher = NULL, \
             totp_pending_wrapped = NULL, totp_pending_cipher = NULL, \
             totp_pending_created_ms = NULL, totp_created_ms = NULL, \
             totp_last_counter = -1 WHERE id = 1",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM totp_backup_codes", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO auth_audit (ts_ms, event, detail) VALUES (?1, 'totp-clear', ?2)",
            rusqlite::params![now_ms, format!("cleared={}", i64::from(cleared))],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(cleared)
    }
}

/// Raw TOTP columns of the singleton.
pub(in super::super) struct TotpRow {
    pub(in super::super) enabled: bool,
    pub(in super::super) wrapped: Option<String>,
    pub(in super::super) cipher: Option<String>,
    pub(in super::super) pending_wrapped: Option<String>,
    pub(in super::super) pending_cipher: Option<String>,
    pub(in super::super) pending_created_ms: Option<i64>,
    pub(in super::super) last_counter: i64,
}

impl TotpRow {
    /// Armed: flag set and sealed secret present.
    pub(in super::super) fn active(&self) -> bool {
        self.enabled
            && self.wrapped.as_deref().is_some_and(|w| !w.is_empty())
            && self.cipher.as_deref().is_some_and(|c| !c.is_empty())
    }
    /// Exactly one pending half present/non-empty.
    fn pending_partial(&self) -> bool {
        let wrapped = self
            .pending_wrapped
            .as_deref()
            .is_some_and(|w| !w.is_empty());
        let cipher = self
            .pending_cipher
            .as_deref()
            .is_some_and(|c| !c.is_empty());
        wrapped != cipher
    }
    fn pending_fresh(&self, now_ms: i64) -> bool {
        self.pending_wrapped.is_some()
            && self.pending_cipher.is_some()
            && self
                .pending_created_ms
                .is_some_and(|created| now_ms - created < PENDING_TTL_MS)
    }
    /// Sealed pair; only called once `active()` holds.
    fn sealed(&self) -> (&str, &str) {
        (
            self.wrapped.as_deref().unwrap_or_default(),
            self.cipher.as_deref().unwrap_or_default(),
        )
    }
}

pub(in super::super) fn read_totp(conn: &rusqlite::Connection) -> Result<TotpRow, String> {
    conn.query_row(
        "SELECT totp_enabled, totp_secret_wrapped, totp_secret_cipher, \
         totp_pending_wrapped, totp_pending_cipher, \
         totp_pending_created_ms, totp_last_counter \
         FROM dashboard_auth WHERE id = 1",
        [],
        |row| {
            Ok(TotpRow {
                enabled: row.get::<_, i64>(0)? != 0,
                wrapped: row.get(1)?,
                cipher: row.get(2)?,
                pending_wrapped: row.get(3)?,
                pending_cipher: row.get(4)?,
                pending_created_ms: row.get(5)?,
                last_counter: row.get(6)?,
            })
        },
    )
    .map_err(|e| e.to_string())
}
