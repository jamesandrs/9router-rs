//! Policy + audit SQLite store and the doctor line.
//! Split from `guardrails.rs` (slice C); moves only.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::policy::{LogRow, Policy, guardrails_enabled};
use super::types::{
    MAX_LOG_LIMIT, MAX_LOG_ROWS, MAX_STATS_DAYS, RETENTION_DAYS, SCOPE_NOTE, TENANT,
};

fn set_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Policy + audit store: separate `<data_dir>/guardrails.sqlite3`
/// (0600 pre-created, WAL, `synchronous=FULL`; keys/auth
/// pattern), Go-named tables and the unique
/// `(tenant_id, scope, scope_id)` index.
pub struct Store {
    conn: rusqlite::Connection,
    path: PathBuf,
}

impl Store {
    #[must_use]
    pub fn db_path(data_dir: &Path) -> PathBuf {
        data_dir.join("guardrails.sqlite3")
    }

    /// Open (creating 0600 first) the guardrails SQLite store and
    /// apply its schema.
    ///
    /// # Errors
    /// When the data directory or the 0600 DB file cannot be created,
    /// SQLite cannot open the file, or applying the table/index schema
    /// fails; the message is the underlying IO/SQLite error.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let path = Self::db_path(data_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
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
             CREATE TABLE IF NOT EXISTS guardrail_policies (\
               id TEXT PRIMARY KEY, \
               tenant_id TEXT NOT NULL DEFAULT 'default', \
               scope TEXT NOT NULL, \
               scope_id TEXT NOT NULL DEFAULT '', \
               name TEXT NOT NULL DEFAULT '', \
               enabled INTEGER NOT NULL DEFAULT 1, \
               config TEXT NOT NULL DEFAULT '{}', \
               created_at TEXT NOT NULL, \
               updated_at TEXT NOT NULL); \
             CREATE UNIQUE INDEX IF NOT EXISTS idx_grp_scope \
               ON guardrail_policies(tenant_id, scope, scope_id); \
             CREATE TABLE IF NOT EXISTS guardrail_logs (\
               id TEXT PRIMARY KEY, \
               tenant_id TEXT NOT NULL DEFAULT 'default', \
               request_id TEXT NOT NULL DEFAULT '', \
               api_key_id TEXT NOT NULL DEFAULT '', \
               provider TEXT NOT NULL DEFAULT '', \
               model TEXT NOT NULL DEFAULT '', \
               chain_id TEXT NOT NULL DEFAULT '', \
               detector TEXT NOT NULL, \
               direction TEXT NOT NULL, \
               action TEXT NOT NULL, \
               severity TEXT NOT NULL DEFAULT '', \
               reason TEXT NOT NULL DEFAULT '', \
               findings TEXT NOT NULL DEFAULT '[]', \
               created_at TEXT NOT NULL); \
             CREATE INDEX IF NOT EXISTS idx_grl_ts \
               ON guardrail_logs(created_at DESC);",
        )
        .map_err(|e| e.to_string())?;
        set_0600(&path.with_extension("sqlite3-wal"));
        set_0600(&path.with_extension("sqlite3-shm"));
        Ok(Self { conn, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn policy_rows(&self, sql: &str, params: &[&str]) -> Result<Vec<Policy>, String> {
        let mut stmt = self.conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok(Policy {
                    id: row.get(0)?,
                    tenant_id: row.get(1)?,
                    scope: row.get(2)?,
                    scope_id: row.get(3)?,
                    name: row.get(4)?,
                    enabled: row.get::<_, i64>(5)? != 0,
                    config: row.get(6)?,
                    created_at: row.get(7)?,
                    updated_at: row.get(8)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    const POLICY_COLUMNS: &'static str =
        "id, tenant_id, scope, scope_id, name, enabled, config, created_at, updated_at";

    /// Enabled policies for one exact scope tuple (Go
    /// `ListGuardrailPolicies`).
    ///
    /// # Errors
    /// When SQLite cannot prepare or run the policy query, or a stored
    /// row does not decode into [`Policy`] column types (corrupt store).
    pub fn list_policies(&self, scope: &str, scope_id: &str) -> Result<Vec<Policy>, String> {
        self.policy_rows(
            &format!(
                "SELECT {} FROM guardrail_policies \
                 WHERE tenant_id = ?1 AND scope = ?2 AND scope_id = ?3 AND enabled = 1 \
                 ORDER BY id",
                Self::POLICY_COLUMNS
            ),
            &[TENANT, scope, scope_id],
        )
    }

    /// Every enabled policy of a scope (Go
    /// `ListGuardrailPoliciesForScope`).
    ///
    /// # Errors
    /// When SQLite cannot prepare or run the scope-wide policy query, or
    /// a stored row does not decode into [`Policy`] column types.
    pub fn list_policies_for_scope(&self, scope: &str) -> Result<Vec<Policy>, String> {
        self.policy_rows(
            &format!(
                "SELECT {} FROM guardrail_policies \
                 WHERE tenant_id = ?1 AND scope = ?2 AND enabled = 1 \
                 ORDER BY scope_id, id",
                Self::POLICY_COLUMNS
            ),
            &[TENANT, scope],
        )
    }

    /// All enabled policies (resolver input).
    ///
    /// # Errors
    /// When SQLite cannot prepare or run the enabled-policies query, or a
    /// stored row does not decode into [`Policy`] column types; callers
    /// resolving guardrails must treat this as store-unavailable, not as
    /// "no policies".
    pub fn all_enabled_policies(&self) -> Result<Vec<Policy>, String> {
        self.policy_rows(
            &format!(
                "SELECT {} FROM guardrail_policies \
                 WHERE tenant_id = ?1 AND enabled = 1 ORDER BY id",
                Self::POLICY_COLUMNS
            ),
            &[TENANT],
        )
    }

    /// One policy by id, `None` when no such row exists.
    ///
    /// # Errors
    /// When SQLite cannot prepare or run the lookup, or the stored row
    /// does not decode into [`Policy`] column types.
    pub fn get_policy(&self, id: &str) -> Result<Option<Policy>, String> {
        Ok(self
            .policy_rows(
                &format!(
                    "SELECT {} FROM guardrail_policies WHERE id = ?1",
                    Self::POLICY_COLUMNS
                ),
                &[id],
            )?
            .into_iter()
            .next())
    }

    /// Insert; `Err` carries the SQLite message so the
    /// handler can map the unique-scope conflict to 409
    /// exactly as Go does.
    ///
    /// # Errors
    /// When the SQLite insert fails — notably the unique
    /// (tenant, scope, `scope_id`) index conflict the handler maps to 409,
    /// a duplicate id, or a locked/corrupt database. The message names
    /// the policy id and carries the SQLite error.
    pub fn create_policy(&self, policy: &mut Policy, now_ms: i64) -> Result<(), String> {
        if policy.config.is_empty() {
            policy.config = "{}".to_string();
        }
        policy.tenant_id = TENANT.to_string();
        let now = crate::keys::rfc3339_utc(now_ms);
        policy.created_at.clone_from(&now);
        policy.updated_at = now;
        self.conn
            .execute(
                "INSERT INTO guardrail_policies \
                 (id, tenant_id, scope, scope_id, name, enabled, config, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    policy.id,
                    policy.tenant_id,
                    policy.scope,
                    policy.scope_id,
                    policy.name,
                    i64::from(policy.enabled),
                    policy.config,
                    policy.created_at,
                    policy.updated_at,
                ],
            )
            .map_err(|e| format!("create guardrail policy {}: {e}", policy.id))?;
        Ok(())
    }

    /// Update one stored policy in place.
    ///
    /// # Errors
    /// When `policy.id` is empty, no row with that id exists for this
    /// tenant (not-found, named), or the SQLite update fails (including
    /// a unique-scope conflict with another policy).
    pub fn update_policy(&self, policy: &Policy, now_ms: i64) -> Result<(), String> {
        if policy.id.is_empty() {
            return Err("update guardrail policy: missing id".to_string());
        }
        let config = if policy.config.is_empty() {
            "{}"
        } else {
            &policy.config
        };
        let changed = self
            .conn
            .execute(
                "UPDATE guardrail_policies \
                 SET scope = ?1, scope_id = ?2, name = ?3, enabled = ?4, \
                     config = ?5, updated_at = ?6 \
                 WHERE id = ?7 AND tenant_id = ?8",
                rusqlite::params![
                    policy.scope,
                    policy.scope_id,
                    policy.name,
                    i64::from(policy.enabled),
                    config,
                    crate::keys::rfc3339_utc(now_ms),
                    policy.id,
                    TENANT,
                ],
            )
            .map_err(|e| format!("update guardrail policy {}: {e}", policy.id))?;
        if changed == 0 {
            return Err(format!("update guardrail policy {}: not found", policy.id));
        }
        Ok(())
    }

    /// Delete one policy by id; a missing id deletes nothing.
    ///
    /// # Errors
    /// Only when the SQLite delete itself fails (locked/corrupt store);
    /// the message names the id. Deleting an absent id is `Ok`.
    pub fn delete_policy(&self, id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "DELETE FROM guardrail_policies WHERE id = ?1 AND tenant_id = ?2",
                rusqlite::params![id, TENANT],
            )
            .map_err(|e| format!("delete guardrail policy {id}: {e}"))?;
        Ok(())
    }

    /// Insert one guardrail audit log row, minting its id if blank.
    ///
    /// # Errors
    /// When minting an id fails to read `/dev/urandom`, or the SQLite
    /// insert fails (duplicate id, locked/corrupt store); the message
    /// names the detector.
    pub fn insert_log(&self, log: &mut LogRow, now_ms: i64) -> Result<(), String> {
        if log.id.is_empty() {
            log.id = crate::keys::mint().map_err(|e| e.to_string())?.0;
        }
        if log.findings.is_empty() {
            log.findings = "[]".to_string();
        }
        log.tenant_id = TENANT.to_string();
        if log.created_at.is_empty() {
            log.created_at = crate::keys::rfc3339_utc(now_ms);
        }
        self.conn
            .execute(
                "INSERT INTO guardrail_logs \
                 (id, tenant_id, request_id, api_key_id, provider, model, chain_id, \
                  detector, direction, action, severity, reason, findings, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                rusqlite::params![
                    log.id,
                    log.tenant_id,
                    log.request_id,
                    log.api_key_id,
                    log.provider,
                    log.model,
                    log.chain_id,
                    log.detector,
                    log.direction,
                    log.action,
                    log.severity,
                    log.reason,
                    log.findings,
                    log.created_at,
                ],
            )
            .map_err(|e| format!("insert guardrail log {}: {e}", log.detector))?;
        // Retention is best-effort: a prune failure never
        // fails the audit write (or the request behind it).
        let _ = self.prune_logs_at(now_ms);
        Ok(())
    }

    /// Bounded audit retention: delete rows older than
    /// `RETENTION_DAYS` and keep only the newest
    /// `MAX_LOG_ROWS`. Returns rows deleted. Callers treat
    /// failure as fail-open (audit never blocks traffic).
    ///
    /// # Errors
    /// When either retention delete (aged rows, then over-cap rows) fails
    /// in SQLite; rows deleted by the first statement stay deleted if the
    /// second fails, and the next prune retries the remainder.
    pub fn prune_logs_at(&self, now_ms: i64) -> Result<usize, String> {
        let cutoff = crate::keys::rfc3339_utc(now_ms - RETENTION_DAYS * 86_400_000);
        let aged = self
            .conn
            .execute(
                "DELETE FROM guardrail_logs WHERE tenant_id = ?1 AND created_at < ?2",
                rusqlite::params![TENANT, cutoff],
            )
            .map_err(|e| e.to_string())?;
        let excess = self
            .conn
            .execute(
                "DELETE FROM guardrail_logs WHERE tenant_id = ?1 AND id NOT IN \
                 (SELECT id FROM guardrail_logs WHERE tenant_id = ?1 \
                  ORDER BY created_at DESC, rowid DESC LIMIT ?2)",
                rusqlite::params![TENANT, MAX_LOG_ROWS],
            )
            .map_err(|e| e.to_string())?;
        Ok(aged + excess)
    }

    /// `(policies stored, policies enabled, audit logs)`.
    ///
    /// # Errors
    /// When the aggregate count query fails in SQLite or a count column
    /// does not decode as an integer (corrupt store).
    pub fn counts(&self) -> Result<(i64, i64, i64), String> {
        self.conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM guardrail_policies WHERE tenant_id = ?1), \
                        (SELECT COUNT(*) FROM guardrail_policies \
                         WHERE tenant_id = ?1 AND enabled = 1), \
                        (SELECT COUNT(*) FROM guardrail_logs WHERE tenant_id = ?1)",
                rusqlite::params![TENANT],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| e.to_string())
    }

    /// Newest first; out-of-range limit resets to 100 (Go
    /// `ListGuardrailLogs`).
    ///
    /// # Errors
    /// When SQLite cannot prepare or run the newest-first log query, or
    /// a stored row does not decode into [`LogRow`] column types. An
    /// out-of-range `limit` is reset to 100, never an error.
    pub fn list_logs(&self, limit: i64) -> Result<Vec<LogRow>, String> {
        let limit = if limit <= 0 || limit > MAX_LOG_LIMIT {
            100
        } else {
            limit
        };
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, tenant_id, request_id, api_key_id, provider, model, chain_id, \
                        detector, direction, action, severity, reason, findings, created_at \
                 FROM guardrail_logs WHERE tenant_id = ?1 \
                 ORDER BY created_at DESC, rowid DESC LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![TENANT, limit], |row| {
                Ok(LogRow {
                    id: row.get(0)?,
                    tenant_id: row.get(1)?,
                    request_id: row.get(2)?,
                    api_key_id: row.get(3)?,
                    provider: row.get(4)?,
                    model: row.get(5)?,
                    chain_id: row.get(6)?,
                    detector: row.get(7)?,
                    direction: row.get(8)?,
                    action: row.get(9)?,
                    severity: row.get(10)?,
                    reason: row.get(11)?,
                    findings: row.get(12)?,
                    created_at: row.get(13)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// Per-detector totals over the last `days` UTC calendar
    /// days, clamped 1..=90 (Go `GetGuardrailStats`).
    ///
    /// # Errors
    /// When SQLite cannot prepare or run the per-detector aggregate, or a
    /// result row does not decode as (detector text, count integer). The
    /// `days` window is clamped to 1..=90, never an error.
    pub fn stats_at(&self, days: i64, now_ms: i64) -> Result<Value, String> {
        let days = days.clamp(1, MAX_STATS_DAYS);
        let day_ms = 86_400_000i64;
        let today_start = now_ms.div_euclid(day_ms) * day_ms;
        let cutoff = crate::keys::rfc3339_utc(today_start - (days - 1) * day_ms);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT detector, COUNT(*) FROM guardrail_logs \
                 WHERE tenant_id = ?1 AND created_at >= ?2 \
                 GROUP BY detector ORDER BY detector",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![TENANT, cutoff], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        let mut totals = Map::new();
        for row in rows {
            let (detector, count) = row.map_err(|e| e.to_string())?;
            totals.insert(detector, json!(count));
        }
        Ok(json!({"days": days, "totals": totals}))
    }
}

/// `doctor` line: enabled state (typed, default off),
/// policy/log counts, retention bound and the scope note.
/// Read-only: never creates the store, never prints matched
/// text or policy config.
#[must_use]
pub fn doctor_line(data_dir: &Path) -> String {
    let raw: Map<String, Value> = std::fs::read(router_core::config_store::config_file(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let state = if guardrails_enabled(&raw) {
        "on"
    } else {
        "off"
    };
    let head = format!(
        "guardrails: {state} (inbound + outbound stream/non-stream warn/mask/block enforcing when on; streaming text/tool/thinking scanned, 512-char hold-back under mask/block; stored warn/mask/block policies enforce immediately, stored provider policies enforce outbound by actual final provider (never inbound), chain dropped; fail-open on oversize/store error)"
    );
    let tail = format!("audit retention {RETENTION_DAYS}d, max {MAX_LOG_ROWS} rows; {SCOPE_NOTE}");
    let path = Store::db_path(data_dir);
    if !path.exists() {
        return format!("{head}, policies 0 enabled/0 stored, audit logs 0; {tail}");
    }
    let opened =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
    let counts = opened.and_then(|conn| {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM guardrail_policies WHERE tenant_id = ?1), \
                    (SELECT COUNT(*) FROM guardrail_policies \
                     WHERE tenant_id = ?1 AND enabled = 1), \
                    (SELECT COUNT(*) FROM guardrail_logs WHERE tenant_id = ?1)",
            rusqlite::params![TENANT],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
    });
    match counts {
        Ok((stored, enabled, logs)) => {
            format!("{head}, policies {enabled} enabled/{stored} stored, audit logs {logs}; {tail}")
        }
        Err(error) => format!("{head}, ERROR reading {}: {error}; {tail}", path.display()),
    }
}
