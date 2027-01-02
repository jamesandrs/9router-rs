//! `OAuth` connections (O1): sealed access/refresh tokens in
//! `providers.sqlite3`, sanitized dashboard rows. Tokens
//! never leave the vault seal; views carry masked display
//! only (security strongest over Go's data blob).

use serde_json::{Value, json};

use super::store::{Store, random_hex};
use super::{OpError, mask_key};
use crate::dashboard::api::format_rfc3339;

pub struct OAuthImport<'a> {
    pub id_prefix: &'a str,
    pub provider: &'a str,
    pub auth_type: &'a str,
    pub name: &'a str,
    pub access: &'a str,
    pub refresh: &'a str,
    pub email: &'a str,
    pub machine_id: &'a str,
    pub expires_at_ms: i64,
    /// Sealed provider-specific JSON (Kiro O2: authMethod,
    /// region, profileArn, OIDC client id/secret). Empty =
    /// keep any stored blob on re-exchange.
    pub data: &'a str,
}

fn apply_last_error(view: &mut Value, data: &Value) {
    if let Some(err) = data
        .get("lastError")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
    {
        view["lastError"] = json!(err);
        if crate::failover::banned_signal(err) {
            view["effectiveStatus"] = json!("banned");
            view["statusVariant"] = json!("error");
            view["isEffectivelyActive"] = json!(false);
        }
    }
}

impl Store {
    pub(crate) fn ensure_oauth_schema(&self) -> Result<(), OpError> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS oauth_connections (\
                   id TEXT PRIMARY KEY, provider TEXT NOT NULL, \
                   authType TEXT NOT NULL DEFAULT 'oauth', \
                   name TEXT NOT NULL, email TEXT NOT NULL DEFAULT '', \
                   machineId TEXT NOT NULL DEFAULT '', \
                   accessWrappedDek TEXT NOT NULL DEFAULT '', \
                   accessCiphertext TEXT NOT NULL DEFAULT '', \
                   refreshWrappedDek TEXT NOT NULL DEFAULT '', \
                   refreshCiphertext TEXT NOT NULL DEFAULT '', \
                   tokenDisplay TEXT NOT NULL DEFAULT '', \
                   expiresAtMs INTEGER NOT NULL DEFAULT 0, \
                   isActive INTEGER NOT NULL DEFAULT 1, \
                   createdAt TEXT NOT NULL, updatedAt TEXT NOT NULL);",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        // Removed-lane purge (see Store::open): Antigravity
        // credential rows never survive a load.
        self.conn
            .execute(
                "DELETE FROM oauth_connections \
                 WHERE provider IN ('antigravity','antigravity-cli','ag','agy')",
                [],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        // O2 migration: sealed provider-data columns.
        let mut stmt = self
            .conn
            .prepare("PRAGMA table_info(oauth_connections)")
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| OpError::message(500, &e.to_string()))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);
        if !cols.iter().any(|c| c == "priority") {
            self.conn
                .execute(
                    "ALTER TABLE oauth_connections ADD COLUMN priority INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| OpError::message(500, &e.to_string()))?;
        }
        for col in ["dataWrappedDek", "dataCiphertext"] {
            if !cols.iter().any(|c| c == col) {
                self.conn
                    .execute(
                        &format!(
                            "ALTER TABLE oauth_connections ADD COLUMN {col} TEXT NOT NULL DEFAULT ''"
                        ),
                        [],
                    )
                    .map_err(|e| OpError::message(500, &e.to_string()))?;
            }
        }
        Ok(())
    }

    /// Pool ids in routing order (priority, createdAt).
    pub(crate) fn oauth_pool_ids(&self, provider: &str) -> Result<Vec<String>, OpError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id FROM oauth_connections WHERE provider=?1 \
                 ORDER BY priority, createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let rows = stmt
            .query_map([provider], |r| r.get::<_, String>(0))
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))
    }

    /// Renumber a pool 1..N in the given order.
    pub(crate) fn oauth_renumber(&self, order: &[String], now_ms: i64) -> Result<(), OpError> {
        for (index, row_id) in order.iter().enumerate() {
            self.conn
                .execute(
                    "UPDATE oauth_connections SET priority=?1,updatedAt=?2 WHERE id=?3",
                    rusqlite::params![
                        i64::try_from(index + 1).unwrap_or(i64::MAX),
                        format_rfc3339(now_ms),
                        row_id
                    ],
                )
                .map_err(|e| OpError::message(500, &e.to_string()))?;
        }
        Ok(())
    }

    /// Heal tied/zero priorities (insert default was 0
    /// for every row) by createdAt order.
    pub(crate) fn heal_oauth_priorities(&self, provider: &str, now_ms: i64) -> Result<(), OpError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,priority FROM oauth_connections \
                 WHERE provider=?1 ORDER BY priority, createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let rows: Vec<(String, i64)> = stmt
            .query_map([provider], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| OpError::message(500, &e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        drop(stmt);
        let mut seen = std::collections::BTreeSet::new();
        if rows
            .iter()
            .any(|(_, priority)| *priority <= 0 || !seen.insert(*priority))
        {
            let order: Vec<String> = rows.into_iter().map(|(id, _)| id).collect();
            self.oauth_renumber(&order, now_ms)?;
        }
        Ok(())
    }

    fn oauth_import_id(import: &OAuthImport<'_>) -> Result<String, OpError> {
        Ok(if import.id_prefix.ends_with('-') {
            // Stable per account when the id_token named one:
            // a re-exchange with a rotated access token then
            // replaces the same row (and keeps its stored
            // refresh token when omitted) instead of piling
            // up stale duplicates. Without an email the id
            // keys the access token itself (named remainder:
            // claude/gitlab userinfo is O3).
            let key = if import.email.is_empty() {
                import.access.to_string()
            } else {
                format!("{}\0{}", import.provider, import.email.to_ascii_lowercase())
            };
            let hash = router_core::sha256::hex_digest(key.as_bytes());
            format!("{}{}", import.id_prefix, &hash[..12])
        } else {
            format!("{}-import-{}", import.id_prefix, random_hex(6)?)
        })
    }

    /// Insert/replace one `OAuth` connection (id = prefix +
    /// short hash of access token when `id_prefix` ends in
    /// `-`, else prefix + random, Go import shape).
    ///
    /// # Errors
    /// Vault disabled (400) or store failure (500).
    pub fn import_oauth(
        &mut self,
        import: &OAuthImport<'_>,
        now_ms: i64,
    ) -> Result<String, OpError> {
        self.ensure_oauth_schema()?;
        let (access_dek, access_ct, _, _) = self.seal_key(import.access)?;
        let (refresh_dek, refresh_ct, _, _) = if import.refresh.is_empty() {
            // Keep a stored refresh token on re-exchange when
            // the provider omitted one (Go persistConnection).
            (String::new(), String::new(), String::new(), String::new())
        } else {
            self.seal_key(import.refresh)?
        };
        let id = Self::oauth_import_id(import)?;
        let (data_dek, data_ct, _, _) = if import.data.is_empty() {
            (String::new(), String::new(), String::new(), String::new())
        } else {
            self.seal_key(import.data)?
        };
        let stamp = format_rfc3339(now_ms);
        let kept_refresh: Option<(String, String)> = if import.refresh.is_empty() {
            self.conn
                .query_row(
                    "SELECT refreshWrappedDek, refreshCiphertext \
                     FROM oauth_connections WHERE id=?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok()
        } else {
            None
        };
        let (refresh_dek, refresh_ct) = kept_refresh.unwrap_or((refresh_dek, refresh_ct));
        let kept_data: Option<(String, String)> = if import.data.is_empty() {
            self.conn
                .query_row(
                    "SELECT dataWrappedDek, dataCiphertext \
                     FROM oauth_connections WHERE id=?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok()
        } else {
            None
        };
        let (data_dek, data_ct) = kept_data.unwrap_or((data_dek, data_ct));
        // A re-exchange that could not resolve the account
        // email must not blank a stored one.
        let kept_email: Option<String> = if import.email.is_empty() {
            self.conn
                .query_row(
                    "SELECT email FROM oauth_connections WHERE id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .ok()
        } else {
            None
        };
        let email = kept_email.as_deref().unwrap_or(import.email);
        // New rows append max+1 in their provider pool;
        // re-exchange keeps its
        // slot (ON CONFLICT never touches priority or
        // isActive: reconnect must not re-enable disabled).
        self.heal_oauth_priorities(import.provider, now_ms)?;
        let priority: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(priority),0)+1 FROM oauth_connections \
                 WHERE provider=?1",
                [import.provider],
                |r| r.get(0),
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        self.conn
            .execute(
                "INSERT INTO oauth_connections \
                 (id,provider,authType,name,email,machineId,accessWrappedDek,\
                  accessCiphertext,refreshWrappedDek,refreshCiphertext,\
                  tokenDisplay,expiresAtMs,isActive,createdAt,updatedAt,dataWrappedDek,dataCiphertext,priority) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1,?13,?13,?14,?15,?16) \
                 ON CONFLICT(id) DO UPDATE SET provider=?2,authType=?3,name=?4,\
                  email=?5,machineId=?6,accessWrappedDek=?7,accessCiphertext=?8,\
                  refreshWrappedDek=?9,refreshCiphertext=?10,tokenDisplay=?11,\
                  expiresAtMs=?12,updatedAt=?13,dataWrappedDek=?14,dataCiphertext=?15",
                rusqlite::params![
                    id,
                    import.provider,
                    import.auth_type,
                    import.name,
                    email,
                    import.machine_id,
                    access_dek,
                    access_ct,
                    refresh_dek,
                    refresh_ct,
                    mask_key(import.access),
                    import.expires_at_ms,
                    stamp,
                    data_dek,
                    data_ct,
                    priority,
                ],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(id)
    }

    /// Sanitized `OAuth` rows for `/api/connections`.
    ///
    /// # Errors
    /// Store read failure.
    pub fn oauth_rows(&self, now_ms: i64) -> Result<Vec<Value>, OpError> {
        self.ensure_oauth_schema()?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,provider,authType,name,email,tokenDisplay,\
                 expiresAtMs,isActive,createdAt,updatedAt,dataWrappedDek,dataCiphertext,priority \
                 FROM oauth_connections ORDER BY \
                 provider, priority, createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let expires: i64 = row.get(6)?;
                let active: i64 = row.get(7)?;
                let past_expiry = expires > 0 && now_ms >= expires;
                let expiry_status = if expires <= 0 {
                    "unknown"
                } else if past_expiry {
                    "expired"
                } else if expires - now_ms <= 7 * 24 * 60 * 60 * 1000 {
                    "expiring_soon"
                } else {
                    "active"
                };
                let effective = active != 0 && !past_expiry;
                // Name masking mirrors sanitize_connection: a
                // token-shaped name never leaves whole.
                let name: String = row.get(3)?;
                let token_run = name
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                    .any(|run| run.chars().count() >= 32);
                let name = if name.chars().count() > 16 && token_run {
                    format!("{}***", name.chars().take(8).collect::<String>())
                } else {
                    name
                };
                let mut view = json!({
                    "id": row.get::<_, String>(0)?,
                    "provider": row.get::<_, String>(1)?,
                    "authType": row.get::<_, String>(2)?,
                    "name": name,
                    "priority": row.get::<_, i64>(12)?.max(1),
                    "isActive": active,
                    "createdAt": row.get::<_, String>(8)?,
                    "updatedAt": row.get::<_, String>(9)?,
                    "expiryStatus": expiry_status,
                    "mediaEnabled": true,
                    "isMediaActive": true,
                    "isEffectivelyActive": effective,
                    "statusVariant": if effective { "success" } else { "default" },
                    "effectiveStatus": if past_expiry {
                        "expired"
                    } else if active != 0 {
                        "active"
                    } else {
                        "disabled"
                    },
                });
                let email: String = row.get(4)?;
                if !email.is_empty() {
                    view["email"] = json!(email);
                }
                let display: String = row.get(5)?;
                if !display.is_empty() {
                    view["apiKeyMasked"] = json!(display);
                }
                if expires > 0 {
                    view["expiresAt"] = json!(format_rfc3339(expires));
                }
                Ok(view)
            })
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let mut views: Vec<Value> = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        // Non-secret provider data subset (Kiro authMethod /
        // region / profileArn); client secrets never leave.
        for view in &mut views {
            let Some(id) = view["id"].as_str().map(str::to_string) else {
                continue;
            };
            if let Ok(Some(creds)) = self.oauth_credentials(&id)
                && let Ok(data) = serde_json::from_str::<Value>(&creds.data)
            {
                let mut subset = json!({});
                for key in ["authMethod", "region", "profileArn"] {
                    if let Some(value) = data.get(key) {
                        subset[key] = value.clone();
                    }
                }
                if subset.as_object().is_some_and(|o| !o.is_empty()) {
                    view["providerSpecificData"] = subset;
                }
                apply_last_error(view, &data);
            }
        }
        Ok(views)
    }

    /// Open one `OAuth` connection's sealed tokens + data
    /// (Kiro O2 routing/refresh seam).
    ///
    /// # Errors
    /// Store failure or unopenable seal (503).
    pub fn oauth_credentials(&self, id: &str) -> Result<Option<OAuthCredentials>, OpError> {
        self.ensure_oauth_schema()?;
        let row = self.conn.query_row(
            "SELECT provider,authType,email,accessWrappedDek,accessCiphertext,\
             refreshWrappedDek,refreshCiphertext,dataWrappedDek,dataCiphertext,\
             expiresAtMs,isActive FROM oauth_connections WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            },
        );
        let (provider, auth_type, email, ad, ac, rd, rc, dd, dc, expires, active) = match row {
            Ok(tuple) => tuple,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(e) => return Err(OpError::message(500, &e.to_string())),
        };
        let open = |dek: &str, ct: &str| -> Result<String, OpError> {
            if dek.is_empty() && ct.is_empty() {
                return Ok(String::new());
            }
            self.vault.open(dek, ct).map_err(|_| {
                OpError::message(
                    503,
                    "stored OAuth token cannot be opened with the current master key",
                )
            })
        };
        Ok(Some(OAuthCredentials {
            id: id.to_string(),
            provider,
            auth_type,
            email,
            access: open(&ad, &ac)?,
            refresh: open(&rd, &rc)?,
            data: open(&dd, &dc)?,
            expires_at_ms: expires,
            active: active != 0,
        }))
    }

    /// Provider slug for one `OAuth` connection id, without
    /// opening sealed tokens (`GET /api/usage/{id}` dispatch).
    ///
    /// # Errors
    /// Store read failure.
    pub fn oauth_provider(&self, id: &str) -> Result<Option<String>, OpError> {
        self.ensure_oauth_schema()?;
        let row = self.conn.query_row(
            "SELECT provider FROM oauth_connections WHERE id=?1",
            [id],
            |r| r.get::<_, String>(0),
        );
        match row {
            Ok(provider) => Ok(Some(provider)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(OpError::message(500, &e.to_string())),
        }
    }

    /// Active `OAuth` connection ids for one provider,
    /// oldest first (routing order).
    ///
    /// # Errors
    /// Store read failure.
    pub fn oauth_active_ids(&self, provider: &str) -> Result<Vec<String>, OpError> {
        self.ensure_oauth_schema()?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id FROM oauth_connections \
                 WHERE provider=?1 AND isActive != 0 \
                 ORDER BY priority, createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let rows = stmt
            .query_map([provider], |r| r.get::<_, String>(0))
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))
    }

    /// Persist refreshed tokens (refresh omitted = keep).
    ///
    /// # Errors
    /// Vault disabled or store failure.
    pub fn oauth_update_tokens(
        &mut self,
        id: &str,
        access: &str,
        refresh: &str,
        expires_at_ms: i64,
        now_ms: i64,
    ) -> Result<(), OpError> {
        self.ensure_oauth_schema()?;
        let (access_dek, access_ct, _, _) = self.seal_key(access)?;
        let stamp = format_rfc3339(now_ms);
        if refresh.is_empty() {
            self.conn.execute(
                "UPDATE oauth_connections SET accessWrappedDek=?1,accessCiphertext=?2,\
                 tokenDisplay=?3,expiresAtMs=?4,updatedAt=?5 WHERE id=?6",
                rusqlite::params![
                    access_dek,
                    access_ct,
                    mask_key(access),
                    expires_at_ms,
                    stamp,
                    id
                ],
            )
        } else {
            let (refresh_dek, refresh_ct, _, _) = self.seal_key(refresh)?;
            self.conn.execute(
                "UPDATE oauth_connections SET accessWrappedDek=?1,accessCiphertext=?2,\
                 refreshWrappedDek=?3,refreshCiphertext=?4,tokenDisplay=?5,\
                 expiresAtMs=?6,updatedAt=?7 WHERE id=?8",
                rusqlite::params![
                    access_dek,
                    access_ct,
                    refresh_dek,
                    refresh_ct,
                    mask_key(access),
                    expires_at_ms,
                    stamp,
                    id
                ],
            )
        }
        .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(())
    }
}

impl Store {
    /// Persist replaced sealed provider data without
    /// touching
    /// tokens.
    ///
    /// # Errors
    /// Vault disabled or store failure.
    pub fn oauth_update_data(&mut self, id: &str, data: &str, now_ms: i64) -> Result<(), OpError> {
        self.ensure_oauth_schema()?;
        let (dek, ct, _, _) = self.seal_key(data)?;
        self.conn
            .execute(
                "UPDATE oauth_connections SET dataWrappedDek=?1,dataCiphertext=?2,                 updatedAt=?3 WHERE id=?4",
                rusqlite::params![dek, ct, format_rfc3339(now_ms), id],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(())
    }

    /// Persist banned signal into sealed data `lastError`
    /// (dashboard Banned tab + routing skip read it).
    pub fn oauth_mark_last_error(&mut self, id: &str, message: &str, now_ms: i64) {
        let Ok(Some(creds)) = self.oauth_credentials(id) else {
            return;
        };
        let mut data: Value = serde_json::from_str(&creds.data).unwrap_or_else(|_| json!({}));
        if !data.is_object() {
            data = json!({});
        }
        data["lastError"] = json!(message.chars().take(512).collect::<String>());
        data["lastErrorAt"] = json!(format_rfc3339(now_ms));
        let _ = self.oauth_update_data(id, &data.to_string(), now_ms);
    }
    pub fn oauth_clear_last_error(&mut self, id: &str, now_ms: i64) {
        let Ok(Some(creds)) = self.oauth_credentials(id) else {
            return;
        };
        let Ok(mut data) = serde_json::from_str::<Value>(&creds.data) else {
            return;
        };
        if data.get("lastError").is_none() {
            return;
        }
        if let Some(map) = data.as_object_mut() {
            map.remove("lastError");
            map.remove("lastErrorAt");
        }
        let _ = self.oauth_update_data(id, &data.to_string(), now_ms);
    }
    #[must_use]
    pub fn oauth_last_error(&self, id: &str) -> String {
        self.oauth_credentials(id)
            .ok()
            .flatten()
            .and_then(|c| serde_json::from_str::<Value>(&c.data).ok())
            .and_then(|d| {
                d.get("lastError")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default()
    }

    /// Backfill the account email on a connection stored
    /// without one (Kiro rows predate email
    /// capture). Fill-only: a stored email is never
    /// overwritten, and a non-email value is ignored.
    ///
    /// # Errors
    /// Store failure.
    pub fn oauth_update_email(
        &mut self,
        id: &str,
        email: &str,
        now_ms: i64,
    ) -> Result<(), OpError> {
        let email = email.trim();
        if !email.contains('@') || email.len() > 320 {
            return Ok(());
        }
        self.ensure_oauth_schema()?;
        self.conn
            .execute(
                "UPDATE oauth_connections SET email=?1,updatedAt=?2 \
                 WHERE id=?3 AND email=''",
                rusqlite::params![email, format_rfc3339(now_ms), id],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(())
    }
}

/// Opened `OAuth` credential material (never serialized).
#[derive(Clone)]
pub struct OAuthCredentials {
    pub id: String,
    pub provider: String,
    pub auth_type: String,
    pub email: String,
    pub access: String,
    pub refresh: String,
    pub data: String,
    pub expires_at_ms: i64,
    pub active: bool,
}

impl std::fmt::Debug for OAuthCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Tokens/data are secrets: never Debug-print them.
        f.debug_struct("OAuthCredentials")
            .field("id", &self.id)
            .field("provider", &self.provider)
            .field("auth_type", &self.auth_type)
            .field("email", &self.email)
            .field("access", &"[REDACTED]")
            .field("refresh", &"[REDACTED]")
            .field("data", &"[REDACTED]")
            .field("expires_at_ms", &self.expires_at_ms)
            .field("active", &self.active)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oauth-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn import<'a>(access: &'a str, refresh: &'a str, email: &'a str) -> OAuthImport<'a> {
        OAuthImport {
            id_prefix: "cx-",
            provider: "codex",
            auth_type: "oauth",
            name: "user@example.com",
            access,
            refresh,
            email,
            machine_id: "",
            expires_at_ms: 2_000_000_000_000,
            data: "",
        }
    }

    #[test]
    fn sealed_masked_stable_reexchange_keeps_refresh() {
        let dir = temp_dir("sealed");
        let mut store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        let id = store
            .import_oauth(
                &import(
                    "access-secret-value-123456",
                    "refresh-secret-value-654321",
                    "User@Example.com",
                ),
                1_700_000_000_000,
            )
            .expect("import");
        // Rotated access, refresh omitted: same row, refresh kept.
        let again = store
            .import_oauth(
                &import("access-rotated-value-999999", "", "user@example.com"),
                1_700_000_100_000,
            )
            .expect("re-exchange");
        assert_eq!(id, again);
        let rows = store.oauth_rows(1_700_000_100_000).expect("rows");
        assert_eq!(rows.len(), 1);
        let text = rows[0].to_string();
        assert!(!text.contains("access-secret"), "{text}");
        assert!(!text.contains("access-rotated"), "{text}");
        assert!(!text.contains("refresh-secret"), "{text}");
        assert!(rows[0]["apiKeyMasked"].as_str().unwrap().contains('•'));
        assert_eq!(rows[0]["expiryStatus"], "active");
        // Sealed at rest: no plaintext token in DB bytes, and
        // the kept refresh pair is non-empty in the row.
        let bytes = std::fs::read(Store::db_path(&dir)).expect("db bytes");
        for secret in [b"access-rotated-value".as_slice(), b"refresh-secret-value"] {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret),
                "plaintext token in providers.sqlite3"
            );
        }
        let kept: String = store
            .conn
            .query_row(
                "SELECT refreshCiphertext FROM oauth_connections WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .expect("refresh row");
        assert_ne!(kept, "");
        // Expired view derives from expiresAtMs.
        let rows = store.oauth_rows(2_000_000_000_001).expect("rows");
        assert_eq!(rows[0]["expiryStatus"], "expired");
        assert_eq!(rows[0]["isEffectivelyActive"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn email_backfill_fills_once_and_rows_expose_it() {
        let dir = temp_dir("email");
        let mut store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        // Kiro shape: stored without an email.
        let id = store
            .import_oauth(
                &import("access-secret-value-123456", "refresh-1", ""),
                1_700_000_000_000,
            )
            .expect("import");
        let rows = store.oauth_rows(1_700_000_000_000).expect("rows");
        assert!(rows[0].get("email").is_none(), "{}", rows[0]);
        store
            .oauth_update_email(&id, "not-an-email", 1_700_000_100_000)
            .expect("ignore junk");
        store
            .oauth_update_email(&id, " Harry@Example.com ", 1_700_000_100_000)
            .expect("backfill");
        // Fill-only: a later resolve never overwrites.
        store
            .oauth_update_email(&id, "other@example.com", 1_700_000_200_000)
            .expect("no overwrite");
        let rows = store.oauth_rows(1_700_000_200_000).expect("rows");
        assert_eq!(rows[0]["email"], "Harry@Example.com");
        let creds = store
            .oauth_credentials(&id)
            .expect("creds")
            .expect("present");
        assert_eq!(creds.email, "Harry@Example.com");
        // Re-exchange without an email keeps the stored one.
        let again = store
            .import_oauth(
                &import("access-secret-value-123456", "", ""),
                1_700_000_300_000,
            )
            .expect("re-exchange");
        assert_eq!(id, again);
        let rows = store.oauth_rows(1_700_000_300_000).expect("rows");
        assert_eq!(rows[0]["email"], "Harry@Example.com");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oauth_disable_enable_reorder_delete() {
        let dir = temp_dir("toggle");
        let mut store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        let first = store
            .import_oauth(
                &import("access-one-123456", "refresh-1", "one@example.com"),
                1_700_000_000_000,
            )
            .expect("import one");
        let second = store
            .import_oauth(
                &import("access-two-123456", "refresh-2", "two@example.com"),
                1_700_000_100_000,
            )
            .expect("import two");
        let payload = |value: Value| value.as_object().expect("object").clone();
        // Disable (numeric 0, UI shape): row + routing agree.
        let active = store
            .oauth_update_connection(
                &first,
                &payload(json!({ "isActive": 0 })),
                1_700_000_200_000,
            )
            .expect("disable")
            .expect("oauth row");
        assert!(!active);
        assert_eq!(
            store.oauth_active_ids("codex").expect("active ids"),
            vec![second.clone()]
        );
        let rows = store.oauth_rows(1_700_000_200_000).expect("rows");
        let disabled = rows.iter().find(|row| row["id"] == first).expect("row");
        assert_eq!(disabled["isActive"], 0);
        assert_eq!(disabled["effectiveStatus"], "disabled");
        // Rename + enable (bool shape).
        let active = store
            .oauth_update_connection(
                &first,
                &payload(json!({ "isActive": true, "name": "Main" })),
                1_700_000_300_000,
            )
            .expect("enable")
            .expect("oauth row");
        assert!(active);
        // Credential replacement is refused, never stored.
        let refused = store
            .oauth_update_connection(
                &first,
                &payload(json!({ "apiKey": "sk-nope" })),
                1_700_000_300_000,
            )
            .expect_err("apiKey refused");
        assert_eq!(refused.status, 400);
        // Unknown id is None (caller 404/gap), not a fake ok.
        assert_eq!(
            store
                .oauth_update_connection("nope", &payload(json!({ "isActive": 0 })), 0)
                .expect("unknown"),
            None
        );
        // Reorder: second moves up, priorities renumber.
        let rows = store
            .oauth_reorder_connection(&second, "up", 1_700_000_400_000)
            .expect("reorder")
            .expect("oauth rows");
        assert_eq!(rows[0]["id"], second);
        assert_eq!(rows[0]["priority"], 1);
        assert_eq!(rows[1]["priority"], 2);
        assert_eq!(
            store.oauth_active_ids("codex").expect("active ids"),
            vec![second.clone(), first.clone()]
        );
        // Disable then re-login keeps the same row disabled:
        // reconnect must not silently re-enable an account
        // the operator toggled off.
        store
            .oauth_update_connection(&first, &payload(json!({ "isActive": false })), 0)
            .expect("disable again");
        store
            .import_oauth(
                &import("access-one-rotated", "", "one@example.com"),
                1_700_000_500_000,
            )
            .expect("re-login");
        assert!(
            !store
                .oauth_active_ids("codex")
                .expect("ids")
                .contains(&first)
        );
        // Delete removes exactly that account.
        assert!(store.oauth_delete_connection(&first).expect("delete"));
        assert!(!store.oauth_delete_connection(&first).expect("delete again"));
        assert_eq!(store.oauth_rows(0).expect("rows").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_vault_refuses_import() {
        let dir = temp_dir("novault");
        let mut store = Store::open(&dir, router_core::vault::Vault::disabled()).expect("open");
        let refused = store
            .import_oauth(&import("access-secret-value-123456", "", ""), 0)
            .expect_err("no vault");
        assert_eq!(refused.status, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn rewrap_rotates_oauth_pairs_and_names_partial() {
        let dir = temp_dir("rewrap");
        let mut store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        let mut with_data = import("access-secret-1", "refresh-secret-1", "a@example.com");
        with_data.data = "{\"clientSecret\":\"synthetic\"}";
        let id = store
            .import_oauth(&with_data, 1_700_000_000_000)
            .expect("import");
        assert_eq!(store.sealed_pair_count(), 3);
        let (rewrapped, failures) = store.rewrap_keys([8u8; 32]);
        assert_eq!((rewrapped, failures.len()), (3, 0), "{failures:?}");
        // Only the new master opens the rotated pairs.
        store.set_vault(router_core::vault::Vault::new([8u8; 32]));
        let creds = store
            .oauth_credentials(&id)
            .expect("creds")
            .expect("present");
        assert_eq!(creds.access, "access-secret-1");
        assert_eq!(creds.refresh, "refresh-secret-1");
        assert!(creds.data.contains("synthetic"));
        // Partial pairs (either half torn) are named
        // failures, and opening one is a 503, never the
        // ciphertext passed through as a token.
        store
            .conn
            .execute(
                "UPDATE oauth_connections SET accessWrappedDek='', refreshCiphertext='' WHERE id=?1",
                [&id],
            )
            .expect("tear pairs");
        let (rewrapped, failures) = store.rewrap_keys([9u8; 32]);
        assert_eq!(rewrapped, 1, "data pair still rotates: {failures:?}");
        assert_eq!(failures.len(), 2, "{failures:?}");
        assert!(failures.iter().all(|f| f.contains("partial sealed pair")));
        let refused = store.oauth_credentials(&id).expect_err("partial 503");
        assert_eq!(refused.status, 503);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oauth_priority_append_heal_and_reorder() {
        let dir = temp_dir("priority");
        let mut store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        let ag = |provider: &'static str, access: &'static str, email: &'static str| OAuthImport {
            id_prefix: "kiro-",
            provider,
            auth_type: "oauth",
            name: email,
            access,
            refresh: "refresh-1",
            email,
            machine_id: "",
            expires_at_ms: 2_000_000_000_000,
            data: "",
        };
        let legacy = store
            .import_oauth(
                &ag("kiro", "access-legacy-123456", "legacy@example.com"),
                1_700_000_000_000,
            )
            .expect("legacy import");
        let canonical = store
            .import_oauth(
                &ag("kiro", "access-canon-123456", "canon@example.com"),
                1_700_000_100_000,
            )
            .expect("canonical import");
        let rows = store.oauth_rows(1_700_000_100_000).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], legacy);
        assert_eq!(rows[0]["priority"], 1, "first appends at 1");
        assert_eq!(rows[1]["id"], canonical);
        assert_eq!(rows[1]["priority"], 2, "second appends max+1 in pool");
        // Legacy 0-ties heal on next insert, created order kept.
        store
            .conn
            .execute("UPDATE oauth_connections SET priority=0", [])
            .expect("tie");
        let third = store
            .import_oauth(
                &ag("kiro", "access-third-123456", "third@example.com"),
                1_700_000_200_000,
            )
            .expect("third import");
        let rows = store.oauth_rows(1_700_000_200_000).expect("rows");
        let order: Vec<(&Value, &Value)> =
            rows.iter().map(|r| (&r["id"], &r["priority"])).collect();
        assert_eq!(
            order,
            vec![
                (&json!(legacy), &json!(1)),
                (&json!(canonical), &json!(2)),
                (&json!(third), &json!(3))
            ]
        );
        // Reorder canonical up within the pool.
        let rows = store
            .oauth_reorder_connection(&canonical, "up", 1_700_000_300_000)
            .expect("reorder")
            .expect("rows");
        assert_eq!(rows.len(), 3, "all rows in pool: {rows:?}");
        assert_eq!(rows[0]["id"], canonical);
        assert_eq!(
            store.oauth_active_ids("kiro").expect("active"),
            vec![canonical.clone(), legacy.clone(), third.clone()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oauth_reconnect_preserves_disabled() {
        let dir = temp_dir("reconnect-disabled");
        let mut store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        let id = store
            .import_oauth(
                &import("access-one-123456", "refresh-1", "one@example.com"),
                1_700_000_000_000,
            )
            .expect("import");
        let payload = json!({ "isActive": 0 })
            .as_object()
            .expect("object")
            .clone();
        store
            .oauth_update_connection(&id, &payload, 1_700_000_100_000)
            .expect("disable");
        // Reconnect/re-exchange same account: tokens rotate, disabled stays.
        let again = store
            .import_oauth(
                &import("access-rotated-999999", "refresh-2", "one@example.com"),
                1_700_000_200_000,
            )
            .expect("reconnect");
        assert_eq!(id, again);
        assert!(
            store.oauth_active_ids("codex").expect("active").is_empty(),
            "reconnect force-enabled disabled row"
        );
        let rows = store.oauth_rows(1_700_000_200_000).expect("rows");
        assert_eq!(rows[0]["isActive"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_credentials_purged_on_open_others_kept() {
        // Removed lane: stored Antigravity OAuth rows (both
        // spellings) purge on load; other providers untouched.
        let dir = temp_dir("agy-purge");
        {
            let mut store =
                Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
            for (provider, email) in [
                ("antigravity", "legacy@example.com"),
                ("antigravity-cli", "canon@example.com"),
            ] {
                store
                    .import_oauth(
                        &OAuthImport {
                            id_prefix: "antigravity-",
                            provider,
                            auth_type: "oauth",
                            name: email,
                            access: "access-secret-123456",
                            refresh: "refresh-secret",
                            email,
                            machine_id: "",
                            expires_at_ms: 2_000_000_000_000,
                            data: "{\"project\":\"p\"}",
                        },
                        1_700_000_000_000,
                    )
                    .expect("seed agy row");
            }
            store
                .import_oauth(
                    &import("access-keep-123456", "refresh-keep", "keep@example.com"),
                    1_700_000_000_000,
                )
                .expect("seed keeper");
        }
        let store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("reopen");
        let agy_left: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM oauth_connections \
                 WHERE provider IN ('antigravity','antigravity-cli','ag','agy')",
                [],
                |r| r.get(0),
            )
            .expect("count agy");
        assert_eq!(agy_left, 0, "antigravity credentials must purge on open");
        let kept: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM oauth_connections", [], |r| r.get(0))
            .expect("count all");
        assert_eq!(kept, 1, "other provider row untouched");
        let rows = store.oauth_rows(1_700_000_100_000).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["provider"], json!("codex"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
