use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::secret::constant_time_eq;
use super::{BACKUP_COALESCE, BACKUP_RETENTION, KeyPolicy};

#[derive(Debug, Clone, PartialEq)]
pub(super) struct KeyRow {
    pub(super) id: String,
    pub(super) key_display: String,
    /// None = SQL NULL (Go list renders null); an explicitly
    /// cleared name is Some("") and renders "" (recorded parity).
    pub(super) name: Option<String>,
    pub(super) note: String,
    pub(super) machine_id: String,
    pub(super) is_active: i64,
    pub(super) created_at: String,
    pub(super) expires_at: String,
    pub(super) last_used_at: String,
    pub(super) used_count: i64,
    pub(super) governance: KeyPolicy,
    pub(super) metadata: String,
    pub(super) quota_reset_id: i64,
}

/// Stored allowlist JSON -> entries. Corrupt JSON is an
/// error everywhere (list, identity, template snapshot,
/// allowlist rewrite): empty means allow-all, so a torn
/// restriction must never degrade to it. Empty string is
/// the legacy no-restriction spelling.
fn parse_allowed_models(raw: &str) -> Result<Vec<String>, String> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let models: Vec<String> = serde_json::from_str(raw)
        .map_err(|_| "allowedModels is corrupt (not a JSON string array)".to_string())?;
    if models.len() > 200 || models.iter().any(|m| m.trim().is_empty()) {
        return Err("allowedModels is corrupt (empty or too many entries)".to_string());
    }
    Ok(models)
}

impl KeyRow {
    /// Go list row shape. `key` is always empty (hash-at-rest
    /// divergence); governance columns are the stored truth.
    /// `usedTokens`/`spentMicros`/`remaining*` are computed
    /// by the caller from activity (see `apply_op` list with
    /// usage) and default 0 here.
    pub(super) fn view(&self) -> Value {
        let or_null = |s: &str| {
            if s.is_empty() { Value::Null } else { json!(s) }
        };
        let g = &self.governance;
        json!({
            "access": {
                "restricted": !g.allowed_models.is_empty(),
                "allow": g.allowed_models,
            },
            "allowedModels": g.allowed_models,
            "id": self.id,
            "key": "",
            "keyDisplay": self.key_display,
            "name": self.name,
            "machineId": or_null(&self.machine_id),
            "isActive": self.is_active,
            "createdAt": self.created_at,
            "rateLimitRpm": g.rate_limit_rpm, "rateLimitTpm": g.rate_limit_tpm,
            "rateLimitConcurrency": g.rate_limit_concurrency,
            "rateLimitRph": g.rate_limit_rph, "rateLimitRpd": g.rate_limit_rpd,
            "tokenQuota": g.token_quota, "queueTimeoutMs": g.queue_timeout_ms,
            "limitMicros": g.limit_micros,
            "budgetUsd": crate::governance::micros_to_usd(g.limit_micros),
            "limitTokens": g.limit_tokens,
            "budgetPeriod": g.budget_period,
            "alertPct": g.alert_pct, "hardCutoff": g.hard_cutoff,
            "planId": g.plan_id,
            "maxBudgetPerSession": g.max_budget_per_session,
            "maxIterations": g.max_iterations,
            "requireSessionID": g.require_session_id,
            "tempBudgetIncreaseMicros": g.temp_budget_increase_micros,
            "tempBudgetExpiry": g.temp_budget_expiry,
            "contextLimit": g.context_limit,
            "expiresAt": self.expires_at,
            "lastUsedAt": self.last_used_at,
            "usedCount": self.used_count,
            "metadata": self.metadata,
            "note": self.note,
            "usedTokens": 0,
            "spentMicros": 0,
            "quotaResetId": self.quota_reset_id,
        })
    }
}

/// The keys store: one SQLite connection under the caller's
/// mutex (same pattern as the activity store).
pub struct KeyStore {
    pub(super) conn: rusqlite::Connection,
    pub(super) path: PathBuf,
    /// Coalesced `usedCount`/`lastUsedAt` deltas (Go
    /// `RecordApiKeyUsage`, 5s flush interval): id ->
    /// (pending count, last-used RFC3339, last flush ms).
    /// Flushed by direct UPDATE — never through the credential
    /// backup path — and before list/toggle/rotate/delete reads
    /// so the dashboard never shows a stale count for a key it
    /// is about to change. A crash loses at most one interval
    /// of counts (Go's stated tradeoff).
    pub(super) pending_usage: std::collections::HashMap<String, (i64, String, i64)>,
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

/// Additive governance columns: existing DBs gain them
/// with unlimited defaults; no row rewrite (additive
/// only, rollback binary selects named columns and
/// simply does not enforce the newer axes).
fn add_governance_columns(conn: &rusqlite::Connection) -> Result<(), String> {
    // rollback binary keeps working and simply does not
    // enforce governance).
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(apiKeys)")
            .map_err(|e| e.to_string())?;
        let existing: std::collections::BTreeSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        for (column, decl) in [
            ("allowedModels", "TEXT NOT NULL DEFAULT '[]'"),
            ("rateLimitRpm", "INTEGER NOT NULL DEFAULT 0"),
            ("rateLimitConcurrency", "INTEGER NOT NULL DEFAULT 0"),
            ("tokenQuota", "INTEGER NOT NULL DEFAULT 0"),
            ("limitMicros", "INTEGER NOT NULL DEFAULT 0"),
            ("limitTokens", "INTEGER NOT NULL DEFAULT 0"),
            ("budgetPeriod", "TEXT NOT NULL DEFAULT ''"),
            ("alertPct", "INTEGER NOT NULL DEFAULT 0"),
            ("hardCutoff", "INTEGER NOT NULL DEFAULT 1"),
            ("metadata", "TEXT NOT NULL DEFAULT ''"),
            ("quotaResetAtMs", "INTEGER NOT NULL DEFAULT 0"),
            ("quotaResetId", "INTEGER NOT NULL DEFAULT 0"),
            ("quotaResetAfterId", "INTEGER NOT NULL DEFAULT 0"),
            // Governance V1 (TPM/RPH/RPD) additive columns.
            ("rateLimitTpm", "INTEGER NOT NULL DEFAULT 0"),
            ("rateLimitRph", "INTEGER NOT NULL DEFAULT 0"),
            ("rateLimitRpd", "INTEGER NOT NULL DEFAULT 0"),
            // Governance V2 (context ceiling) additive column.
            ("contextLimit", "INTEGER NOT NULL DEFAULT 0"),
            // Governance V3 (queue timeout) additive column.
            ("queueTimeoutMs", "INTEGER NOT NULL DEFAULT 0"),
            // Governance V4 (temp budget raise) additive columns.
            ("tempBudgetIncreaseMicros", "INTEGER NOT NULL DEFAULT 0"),
            ("tempBudgetExpiry", "TEXT NOT NULL DEFAULT ''"),
            // Governance V5 (session caps) additive columns.
            ("maxBudgetPerSession", "INTEGER NOT NULL DEFAULT 0"),
            ("maxIterations", "INTEGER NOT NULL DEFAULT 0"),
            ("requireSessionID", "INTEGER NOT NULL DEFAULT 0"),
            // Governance V6 (plan assignment) additive column.
            ("planId", "TEXT NOT NULL DEFAULT ''"),
        ] {
            if !existing.contains(column) {
                conn.execute_batch(&format!("ALTER TABLE apiKeys ADD COLUMN {column} {decl}"))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

impl KeyStore {
    #[must_use]
    pub fn db_path(data_dir: &Path) -> PathBuf {
        data_dir.join("keys.sqlite3")
    }

    /// Open (creating 0600 first so the file never exists with
    /// looser permissions) and apply the additive schema.
    ///
    /// # Errors
    /// When the data directory cannot be created, an existing DB file is
    /// present but not owner-readable/writable (refused as a corrupt/
    /// tamper signal, never chmod-repaired), creating the 0600 file
    /// fails, or SQLite cannot open the file or apply the schema and
    /// additive governance columns.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let path = Self::db_path(data_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if path.exists() {
            // Present but owner-unreadable/unwritable is a
            // corrupt-state signal, not a permission to repair:
            // silently chmod-ing it back would mask tampering
            // and turn a fail-closed state into an open one.
            // (A merely loose mode, e.g. 0644, is tightened
            // below as before.)
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(&path)
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode();
                if mode & 0o600 != 0o600 {
                    return Err(format!(
                        "keys database {} is present but not owner-readable/writable (mode {:o})",
                        path.display(),
                        mode & 0o777
                    ));
                }
            }
        }
        if !path.exists() {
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
             PRAGMA foreign_keys=ON; \
             CREATE TABLE IF NOT EXISTS apiKeys (\
               id TEXT PRIMARY KEY, \
               keyHash TEXT NOT NULL UNIQUE, \
               keyDisplay TEXT NOT NULL, \
               name TEXT, \
               note TEXT NOT NULL DEFAULT '', \
               machineId TEXT NOT NULL DEFAULT '', \
               isActive INTEGER NOT NULL DEFAULT 1, \
               createdAt TEXT NOT NULL, \
               updatedAt TEXT NOT NULL DEFAULT '', \
               expiresAt TEXT NOT NULL DEFAULT '', \
               lastUsedAt TEXT NOT NULL DEFAULT '', \
               usedCount INTEGER NOT NULL DEFAULT 0);",
        )
        .map_err(|e| e.to_string())?;
        add_governance_columns(&conn)?;
        super::plans::ensure_plans_table(&conn)?;
        super::templates::ensure_templates_table(&conn)?;
        // WAL sidecars carry the same hashes; keep them 0600 too.
        set_0600(&path.with_extension("sqlite3-wal"));
        set_0600(&path.with_extension("sqlite3-shm"));
        Ok(Self {
            conn,
            path,
            pending_usage: std::collections::HashMap::new(),
        })
    }

    /// Numbered 0600 snapshot before a mutation (retention 3).
    pub(super) fn backup(&self) -> Result<(), String> {
        let bak = |n: usize| self.path.with_extension(format!("sqlite3.bak.{n}"));
        // Coalesce bursts: a snapshot younger than the window
        // already covers this mutation's pre-state closely
        // enough; rotating on every write would let 3 rapid
        // mutations evict every older good backup. A failed
        // snapshot still fails the mutation (below).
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
            .map_err(|e| format!("keys backup failed: {e}"))?;
        set_0600(&dest);
        Ok(())
    }

    pub(super) fn rows(&self) -> Result<Vec<KeyRow>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, keyDisplay, name, note, machineId, isActive, \
                 createdAt, expiresAt, lastUsedAt, usedCount, \
                 allowedModels, rateLimitRpm, rateLimitConcurrency, \
                 tokenQuota, limitMicros, limitTokens, budgetPeriod, \
                 alertPct, hardCutoff, metadata, quotaResetAtMs, \
                 quotaResetId, quotaResetAfterId, rateLimitTpm, \
                 rateLimitRph, rateLimitRpd, contextLimit, queueTimeoutMs, \
                 tempBudgetIncreaseMicros, tempBudgetExpiry, \
                 maxBudgetPerSession, maxIterations, requireSessionID, planId \
                 FROM apiKeys ORDER BY createdAt DESC, rowid DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok(KeyRow {
                    id: row.get(0)?,
                    key_display: row.get(1)?,
                    name: row.get(2)?,
                    note: row.get(3)?,
                    machine_id: row.get(4)?,
                    is_active: row.get(5)?,
                    created_at: row.get(6)?,
                    expires_at: row.get(7)?,
                    last_used_at: row.get(8)?,
                    used_count: row.get(9)?,
                    governance: KeyPolicy {
                        allowed_models: parse_allowed_models(&row.get::<_, String>(10)?).map_err(
                            |message| {
                                rusqlite::Error::InvalidColumnType(
                                    10,
                                    format!(
                                        "api key {} {message}; refusing to read it as allow-all",
                                        row.get::<_, String>(0).unwrap_or_default()
                                    ),
                                    rusqlite::types::Type::Text,
                                )
                            },
                        )?,
                        rate_limit_rpm: row.get(11)?,
                        rate_limit_concurrency: row.get(12)?,
                        token_quota: row.get(13)?,
                        limit_micros: row.get(14)?,
                        limit_tokens: row.get(15)?,
                        budget_period: row.get(16)?,
                        alert_pct: row.get(17)?,
                        hard_cutoff: row.get::<_, i64>(18)? != 0,
                        rate_limit_tpm: row.get(23)?,
                        rate_limit_rph: row.get(24)?,
                        rate_limit_rpd: row.get(25)?,
                        context_limit: row.get(26)?,
                        queue_timeout_ms: row.get(27)?,
                        temp_budget_increase_micros: row.get(28)?,
                        temp_budget_expiry: row.get(29)?,
                        max_budget_per_session: row.get(30)?,
                        max_iterations: row.get(31)?,
                        require_session_id: row.get::<_, i64>(32)? != 0,
                        plan_id: row.get(33)?,
                        global_concurrency_only: false,
                        quota_reset_at_ms: row.get(20)?,
                        quota_reset_after_id: row.get(22)?,
                    },
                    metadata: row.get(19)?,
                    quota_reset_id: row.get(21)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub(super) fn exists(&self, id: &str) -> Result<bool, String> {
        self.conn
            .query_row("SELECT COUNT(*) FROM apiKeys WHERE id = ?1", [id], |r| {
                r.get::<_, i64>(0)
            })
            .map(|n| n > 0)
            .map_err(|e| e.to_string())
    }

    /// (total, active) for doctor; counts only, never secrets.
    ///
    /// # Errors
    /// When the count query fails in SQLite or its columns do not decode
    /// as integers (corrupt store); doctor reports counts as unavailable
    /// rather than zero in that case.
    pub fn counts(&self) -> Result<(i64, i64), String> {
        self.conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(isActive),0) FROM apiKeys",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())
    }

    /// Rewrite stored allowlists through `f` (dead-model strip
    /// after a provider sync): rows where `f` returns `Some` are
    /// persisted under the usual credential backup. Returns how
    /// many keys changed.
    ///
    /// # Errors
    /// Backup or DB failure, named; nothing is half-claimed —
    /// the caller logs and the next sync retries.
    pub fn rewrite_allowlists(
        &mut self,
        now_rfc3339: &str,
        mut f: impl FnMut(&[String]) -> Option<Vec<String>>,
    ) -> Result<usize, String> {
        let rows = self.rows()?;
        let mut changed: Vec<(String, Vec<String>)> = Vec::new();
        for row in &rows {
            if let Some(next) = f(&row.governance.allowed_models) {
                changed.push((row.id.clone(), next));
            }
        }
        if changed.is_empty() {
            return Ok(0);
        }
        self.backup()?;
        for (id, models) in &changed {
            self.conn
                .execute(
                    "UPDATE apiKeys SET allowedModels = ?1, updatedAt = ?2 WHERE id = ?3",
                    rusqlite::params![
                        serde_json::to_string(models).unwrap_or_else(|_| "[]".to_string()),
                        now_rfc3339,
                        id,
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(changed.len())
    }

    /// 1a-ii lookup seam: resolve a presented secret to its row
    /// id iff active and unexpired at `now_rfc3339`. Reads the
    /// DB every call (revocation is immediate; no cache), and
    /// the hash compare is constant-time.
    pub fn lookup_active(&self, secret: &str, now_rfc3339: &str) -> Option<String> {
        let hash = router_core::sha256::hex_digest(secret.as_bytes());
        let row = self.conn.query_row(
            "SELECT id, keyHash, isActive, expiresAt FROM apiKeys WHERE keyHash = ?1",
            [&hash],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        );
        let (id, stored, is_active, expires_at) = row.ok()?;
        if !constant_time_eq(stored.as_bytes(), hash.as_bytes()) || is_active != 1 {
            return None;
        }
        if !expires_at.is_empty() && expires_at.as_str() <= now_rfc3339 {
            return None;
        }
        Some(id)
    }
}
