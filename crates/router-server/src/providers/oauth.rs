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
            .map_err(|e| OpError::message(500, &e.to_string()))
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
        let id = if import.id_prefix.ends_with('-') {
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
        self.conn
            .execute(
                "INSERT INTO oauth_connections \
                 (id,provider,authType,name,email,machineId,accessWrappedDek,\
                  accessCiphertext,refreshWrappedDek,refreshCiphertext,\
                  tokenDisplay,expiresAtMs,isActive,createdAt,updatedAt) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1,?13,?13) \
                 ON CONFLICT(id) DO UPDATE SET provider=?2,authType=?3,name=?4,\
                  email=?5,machineId=?6,accessWrappedDek=?7,accessCiphertext=?8,\
                  refreshWrappedDek=?9,refreshCiphertext=?10,tokenDisplay=?11,\
                  expiresAtMs=?12,updatedAt=?13",
                rusqlite::params![
                    id,
                    import.provider,
                    import.auth_type,
                    import.name,
                    import.email,
                    import.machine_id,
                    access_dek,
                    access_ct,
                    refresh_dek,
                    refresh_ct,
                    mask_key(import.access),
                    import.expires_at_ms,
                    stamp,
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
                 expiresAtMs,isActive,createdAt,updatedAt \
                 FROM oauth_connections ORDER BY createdAt, rowid",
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
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))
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
    fn no_vault_refuses_import() {
        let dir = temp_dir("novault");
        let mut store = Store::open(&dir, router_core::vault::Vault::disabled()).expect("open");
        let refused = store
            .import_oauth(&import("access-secret-value-123456", "", ""), 0)
            .expect_err("no vault");
        assert_eq!(refused.status, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
