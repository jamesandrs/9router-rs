use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{Connection, Node, OpError, check_base_url, mask_key};
use crate::dashboard::api::format_rfc3339;

/// One `OAuth` row's sealed pairs: id + access/refresh/
/// data (wrapped DEK, ciphertext) halves.
type OAuthSealedRow = (String, String, String, String, String, String, String);

const BACKUP_RETENTION: usize = 3;
const BACKUP_COALESCE: std::time::Duration = std::time::Duration::from_secs(60);

/// The custom-provider store: one SQLite connection under
/// the caller's mutex (auth/keys pattern), vault for sealing.
pub struct Store {
    pub(super) conn: rusqlite::Connection,
    path: PathBuf,
    pub(super) vault: router_core::vault::Vault,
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

pub(super) fn text(payload: &Map<String, Value>, key: &str) -> String {
    payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub(super) fn flag(payload: &Map<String, Value>, key: &str) -> bool {
    payload
        .get(key)
        .and_then(crate::dashboard::api::parse_media_bool)
        .unwrap_or(false)
}

pub(super) fn random_hex(bytes: usize) -> Result<String, OpError> {
    use std::io::Read as _;
    let mut buf = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut buf))
        .map_err(|_| OpError::message(500, "random source unavailable"))?;
    Ok(buf.iter().fold(String::new(), |mut out, byte| {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
        out
    }))
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(48).collect()
}

fn sanitize_base_url(node_type: &str, raw: &str) -> String {
    let mut url = raw.trim().trim_end_matches('/').to_string();
    if node_type == "anthropic-compatible"
        && let Some(stripped) = url.strip_suffix("/messages")
    {
        url = stripped.trim_end_matches('/').to_string();
    }
    url
}

impl Store {
    #[must_use]
    pub fn db_path(data_dir: &Path) -> PathBuf {
        data_dir.join("providers.sqlite3")
    }

    /// Open (creating 0600 first) and apply the schema.
    ///
    /// # Errors
    /// Data-dir creation, present-but-unreadable DB (refused,
    /// never chmod-repaired), or SQLite open/schema failure.
    pub fn open(data_dir: &Path, vault: router_core::vault::Vault) -> Result<Self, String> {
        let path = Self::db_path(data_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if path.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(&path)
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode();
                if mode & 0o600 != 0o600 {
                    return Err(format!(
                        "providers database {} is present but not owner-readable/writable \
                         (mode {:o})",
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
             PRAGMA foreign_keys=ON; \
             CREATE TABLE IF NOT EXISTS nodes (\
               id TEXT PRIMARY KEY, type TEXT NOT NULL, name TEXT NOT NULL, \
               prefix TEXT NOT NULL, apiType TEXT NOT NULL DEFAULT '', \
               baseUrl TEXT NOT NULL, urlSuffix TEXT NOT NULL DEFAULT '', \
               urlSuffixGenerated INTEGER NOT NULL DEFAULT 0, \
               createdAt TEXT NOT NULL, updatedAt TEXT NOT NULL); \
             CREATE TABLE IF NOT EXISTS connections (\
               id TEXT PRIMARY KEY, \
               nodeId TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE, \
               name TEXT NOT NULL, displayName TEXT NOT NULL DEFAULT '', \
               priority INTEGER NOT NULL DEFAULT 1, \
               isActive INTEGER NOT NULL DEFAULT 1, \
               defaultModel TEXT NOT NULL DEFAULT '', \
               ignoreRateLimit INTEGER NOT NULL DEFAULT 0, \
               allowPrivateNetworking INTEGER NOT NULL DEFAULT 0, \
               apiKeyWrappedDek TEXT NOT NULL DEFAULT '', \
               apiKeyCiphertext TEXT NOT NULL DEFAULT '', \
               apiKeyHash TEXT NOT NULL DEFAULT '', \
               apiKeyDisplay TEXT NOT NULL DEFAULT '', \
               createdAt TEXT NOT NULL, updatedAt TEXT NOT NULL, \
               accountId TEXT NOT NULL DEFAULT '');",
        )
        .map_err(|e| e.to_string())?;
        // Migration: per-connection accountId (Cloudflare
        // Workers AI) on stores created before it existed.
        // Additive with a default; existing rows read ''.
        let has_account_id = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(connections)")
                .map_err(|e| e.to_string())?;
            let columns = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            columns.iter().any(|name| name == "accountId")
        };
        if !has_account_id {
            conn.execute_batch(
                "ALTER TABLE connections ADD COLUMN accountId TEXT NOT NULL DEFAULT '';",
            )
            .map_err(|e| e.to_string())?;
        }
        // Removed-lane purge: stored Antigravity OAuth
        // credentials (every provider spelling) delete on
        // load, before any read can surface or dial them.
        // Other providers' rows are untouched; historical
        // activity/log labels live in a different store
        // and keep their stored provider names.
        let has_oauth = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type='table' AND name='oauth_connections'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?
            > 0;
        if has_oauth {
            conn.execute(
                "DELETE FROM oauth_connections \
                 WHERE provider IN ('antigravity','antigravity-cli','ag','agy')",
                [],
            )
            .map_err(|e| e.to_string())?;
        }
        set_0600(&path.with_extension("sqlite3-wal"));
        set_0600(&path.with_extension("sqlite3-shm"));
        Ok(Self { conn, path, vault })
    }

    /// Swap the sealing vault after a master-key rotation;
    /// existing rows rewrap via [`Store::rewrap_keys`].
    pub fn set_vault(&mut self, vault: router_core::vault::Vault) {
        self.vault = vault;
    }

    pub(super) fn backup(&self) -> Result<(), OpError> {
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
            .map_err(|e| OpError::message(500, &format!("providers backup failed: {e}")))?;
        set_0600(&dest);
        Ok(())
    }

    /// (nodes, connections, active connections) for doctor.
    ///
    /// # Errors
    /// SQLite count failure (corrupt store).
    pub fn counts(&self) -> Result<(i64, i64, i64), String> {
        let nodes = self
            .conn
            .query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        let (connections, active) = self
            .conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(isActive),0) FROM connections",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        Ok((nodes, connections, active))
    }

    /// All nodes, creation order.
    ///
    /// # Errors
    /// Store read failure.
    pub fn nodes(&self) -> Result<Vec<Node>, OpError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,type,name,prefix,apiType,baseUrl,urlSuffix,\
                 urlSuffixGenerated,createdAt,updatedAt FROM nodes \
                 ORDER BY createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Node {
                    id: row.get(0)?,
                    node_type: row.get(1)?,
                    name: row.get(2)?,
                    prefix: row.get(3)?,
                    api_type: row.get(4)?,
                    base_url: row.get(5)?,
                    url_suffix: row.get(6)?,
                    url_suffix_generated: row.get::<_, i64>(7)? != 0,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                })
            })
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))
    }

    /// One node by id.
    ///
    /// # Errors
    /// Store read failure.
    pub fn node(&self, id: &str) -> Result<Option<Node>, OpError> {
        Ok(self.nodes()?.into_iter().find(|node| node.id == id))
    }

    /// All connections, priority order.
    ///
    /// # Errors
    /// Store read failure.
    pub fn connections(&self) -> Result<Vec<Connection>, OpError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,nodeId,name,displayName,priority,isActive,defaultModel,\
                 ignoreRateLimit,allowPrivateNetworking,apiKeyDisplay,createdAt,updatedAt,\
                 accountId \
                 FROM connections ORDER BY priority, createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Connection {
                    id: row.get(0)?,
                    node_id: row.get(1)?,
                    name: row.get(2)?,
                    display_name: row.get(3)?,
                    priority: row.get(4)?,
                    is_active: row.get::<_, i64>(5)? != 0,
                    default_model: row.get(6)?,
                    ignore_rate_limit: row.get::<_, i64>(7)? != 0,
                    allow_private_networking: row.get::<_, i64>(8)? != 0,
                    key_display: row.get(9)?,
                    created_at: row.get(10)?,
                    updated_at: row.get(11)?,
                    account_id: row.get(12)?,
                })
            })
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))
    }

    fn check_prefix(&self, prefix: &str, exclude_id: &str) -> Result<(), OpError> {
        if crate::dashboard::api::is_reserved_prefix(prefix) {
            return Err(OpError {
                status: 409,
                body: json!({
                    "error": format!("Prefix \"{prefix}\" is already used by a built-in provider"),
                    "code": "PREFIX_CONFLICT",
                    "prefix": prefix,
                    "conflict": prefix,
                }),
            });
        }
        if let Some(existing) = self
            .nodes()?
            .iter()
            .find(|node| node.id != exclude_id && node.prefix.eq_ignore_ascii_case(prefix))
        {
            return Err(OpError {
                status: 409,
                body: json!({
                    "error": format!("Prefix \"{prefix}\" is already used by \"{}\"", existing.name),
                    "code": "PREFIX_CONFLICT",
                    "prefix": prefix,
                    "conflict": existing.id,
                }),
            });
        }
        Ok(())
    }

    fn check_node_name(&self, name: &str, exclude_id: &str) -> Result<(), OpError> {
        if let Some(existing) = self
            .nodes()?
            .iter()
            .find(|node| node.id != exclude_id && node.name.eq_ignore_ascii_case(name))
        {
            return Err(OpError {
                status: 409,
                body: json!({
                    "error": format!("A provider named \"{}\" already exists", existing.name),
                    "code": "PROVIDER_NAME_CONFLICT",
                    "existingId": existing.id,
                    "existingName": existing.name,
                }),
            });
        }
        Ok(())
    }

    /// Validate + normalize node fields shared by create/update.
    fn node_fields(
        payload: &Map<String, Value>,
        existing: Option<&Node>,
        auth_on: bool,
    ) -> Result<(String, String, String, String, String), OpError> {
        let node_type = {
            let value = text(payload, "type");
            if !value.is_empty() {
                value
            } else if let Some(node) = existing {
                node.node_type.clone()
            } else {
                "openai-compatible".to_string()
            }
        };
        // `apiType: "embedding"` is the same node family as
        // the UI's `custom-embedding` type (M1): normalize
        // to the UI spelling so ids/views stay one shape.
        let node_type = if text(payload, "apiType") == "embedding"
            && matches!(node_type.as_str(), "openai-compatible" | "custom-embedding")
        {
            "custom-embedding".to_string()
        } else {
            node_type
        };
        if !matches!(
            node_type.as_str(),
            "openai-compatible" | "anthropic-compatible" | "custom-embedding"
        ) {
            return Err(OpError::message(
                501,
                "only openai-compatible, anthropic-compatible and custom-embedding                  custom nodes are supported",
            ));
        }
        let api_type = {
            let value = text(payload, "apiType");
            if !value.is_empty() {
                value
            } else if let Some(node) = existing {
                node.api_type.clone()
            } else if node_type == "openai-compatible" {
                "chat".to_string()
            } else if node_type == "custom-embedding" {
                "embedding".to_string()
            } else {
                String::new()
            }
        };
        if node_type == "custom-embedding" && api_type != "embedding" {
            return Err(OpError::message(
                501,
                "only the embedding apiType is supported for custom-embedding nodes",
            ));
        }
        if node_type == "openai-compatible" && api_type != "chat" {
            return Err(OpError::message(
                501,
                "only the chat apiType is supported for openai-compatible nodes",
            ));
        }
        let name = text(payload, "name");
        if name.is_empty() {
            return Err(OpError::message(400, "Name is required"));
        }
        let base_url = {
            let value = text(payload, "baseUrl");
            let value = if value.is_empty() {
                if node_type == "anthropic-compatible" {
                    "https://api.anthropic.com/v1".to_string()
                } else {
                    "https://api.openai.com/v1".to_string()
                }
            } else {
                value
            };
            sanitize_base_url(&node_type, &value)
        };
        check_base_url(&base_url, flag(payload, "allowPrivateNetworking"), auth_on)
            .map_err(|message| OpError::message(400, &message))?;
        let prefix = text(payload, "prefix");
        if node_type == "custom-embedding" && prefix.is_empty() && existing.is_none() {
            return Err(OpError::message(
                400,
                "Prefix is required for custom embedding providers.",
            ));
        }
        Ok((node_type, api_type, name, base_url, prefix))
    }

    /// `POST /api/provider-nodes` (201 `{node}`).
    ///
    /// # Errors
    /// Validation, name/prefix/suffix conflicts (409), SSRF
    /// refusal, or store failure.
    pub fn create_node(
        &mut self,
        payload: &Map<String, Value>,
        auth_on: bool,
        now_ms: i64,
    ) -> Result<Node, OpError> {
        let (node_type, api_type, name, base_url, prefix_in) =
            Self::node_fields(payload, None, auth_on)?;
        self.check_node_name(&name, "")?;
        let suffix_in = text(payload, "urlSuffix");
        let (url_suffix, generated) = if suffix_in.is_empty() {
            (random_hex(4)?, true)
        } else {
            crate::dashboard::stub::validate_node_suffix(&suffix_in)
                .map_err(|message| OpError::message(400, &message))?;
            (suffix_in, false)
        };
        let id = format!(
            "{}-{url_suffix}",
            crate::dashboard::stub::node_id_literal(&node_type, &api_type)
        );
        if id.len() > 96 {
            return Err(OpError::message(400, "The provider id is too long."));
        }
        if self.node(&id)?.is_some() {
            return Err(OpError::coded(
                409,
                "URL suffix is already taken",
                "SUFFIX_CONFLICT",
            ));
        }
        let prefix = if prefix_in.is_empty() {
            // Automatic: suffix slug, else name slug, uniquified.
            let base = slug(&url_suffix);
            let base = if base.is_empty() { slug(&name) } else { base };
            let base = if base.is_empty() {
                "custom".to_string()
            } else {
                base
            };
            let mut candidate = base.clone();
            let mut n = 2;
            while self.check_prefix(&candidate, "").is_err() {
                candidate = format!("{base}-{n}");
                n += 1;
            }
            candidate
        } else {
            self.check_prefix(&prefix_in, "")?;
            prefix_in
        };
        self.backup()?;
        let stamp = format_rfc3339(now_ms);
        self.conn
            .execute(
                "INSERT INTO nodes VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                rusqlite::params![
                    id,
                    node_type,
                    name,
                    prefix,
                    api_type,
                    base_url,
                    url_suffix,
                    i64::from(generated),
                    stamp,
                    stamp,
                ],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        self.node(&id)?
            .ok_or_else(|| OpError::message(500, "node vanished after create"))
    }

    /// Seed (or fetch) a built-in provider's internal
    /// node from the registry. Insert-only: an existing
    /// built-in node keeps its operator-repointed
    /// `base_url`. A user node already holding the node id
    /// under a different prefix is a named 409, never
    /// silently adopted.
    ///
    /// # Errors
    /// Node-id collision with a user node (409), store
    /// failure.
    pub fn ensure_builtin_node(
        &mut self,
        row: super::builtin::Builtin,
        now_ms: i64,
    ) -> Result<Node, OpError> {
        let id = row.node_id();
        if let Some(existing) = self.node(&id)? {
            if super::builtin::row_for_node(&existing).is_some() {
                return Ok(existing);
            }
            return Err(OpError::coded(
                409,
                "URL suffix is already taken",
                "SUFFIX_CONFLICT",
            ));
        }
        self.backup()?;
        let stamp = format_rfc3339(now_ms);
        self.conn
            .execute(
                "INSERT INTO nodes VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                rusqlite::params![
                    id,
                    "openai-compatible",
                    row.name,
                    row.id,
                    "chat",
                    row.base_url,
                    row.id,
                    0,
                    stamp,
                    stamp,
                ],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        self.node(&id)?
            .ok_or_else(|| OpError::message(500, "builtin node vanished after seed"))
    }

    /// `PUT /api/provider-nodes/{id}`. Suffix rename is
    /// refused v1 (plan decision 9); prefix change returns
    /// the old prefix so the caller rewrites combos/allowlist.
    ///
    /// # Errors
    /// Unknown node (404), validation/conflicts, suffix rename.
    pub fn update_node(
        &mut self,
        id: &str,
        payload: &Map<String, Value>,
        auth_on: bool,
        now_ms: i64,
    ) -> Result<(Node, String), OpError> {
        let Some(existing) = self.node(id)? else {
            return Err(OpError::message(404, "Provider node not found"));
        };
        let suffix_in = text(payload, "urlSuffix");
        if !suffix_in.is_empty() && suffix_in != existing.url_suffix {
            return Err(OpError::message(
                400,
                "renaming a provider node URL suffix is not supported",
            ));
        }
        let (node_type, api_type, name, mut base_url, prefix_in) =
            Self::node_fields(payload, Some(&existing), auth_on)?;
        // Rename-only update of a locked-base node
        // (Cloudflare / Ollama Local, no baseUrl sent):
        // keep the locked base rather than the generic
        // default node_fields filled in.
        if let Some(locked) =
            super::builtin::row_for_node(&existing).and_then(|row| row.locked_base_url())
            && text(payload, "baseUrl").is_empty()
        {
            base_url = locked.to_string();
        }
        if node_type != existing.node_type {
            return Err(OpError::message(
                400,
                "changing a provider node type is not supported",
            ));
        }
        self.check_node_name(&name, id)?;
        // Built-in node: prefix is the catalog id and
        // stays locked (base_url may be repointed).
        if super::builtin::row_for_node(&existing).is_some()
            && !prefix_in.is_empty()
            && prefix_in != existing.prefix
        {
            return Err(OpError::coded(
                409,
                "built-in provider prefix cannot be changed",
                "PREFIX_CONFLICT",
            ));
        }
        // Locked-base node: Cloudflare's base is the
        // api.cloudflare.com template (the account id
        // lives per-connection, so a repoint would send
        // the token to an operator-chosen host) and
        // Ollama Local's is the exact loopback base (a
        // repoint would dial a LAN/remote host keyless).
        if let Some(row) = super::builtin::row_for_node(&existing)
            && let Some(locked) = row.locked_base_url()
            && base_url != locked
        {
            return Err(OpError::coded(
                409,
                row.locked_base_message(),
                "BASE_URL_LOCKED",
            ));
        }
        let prefix = if prefix_in.is_empty() || prefix_in == existing.prefix {
            existing.prefix.clone()
        } else {
            self.check_prefix(&prefix_in, id)?;
            prefix_in
        };
        self.backup()?;
        self.conn
            .execute(
                "UPDATE nodes SET name=?1,prefix=?2,apiType=?3,baseUrl=?4,updatedAt=?5 \
                 WHERE id=?6",
                rusqlite::params![name, prefix, api_type, base_url, format_rfc3339(now_ms), id],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let node = self
            .node(id)?
            .ok_or_else(|| OpError::message(500, "node vanished after update"))?;
        Ok((node, existing.prefix))
    }

    /// `DELETE /api/provider-nodes/{id}`: cascades its
    /// connections; returns the node so the caller prunes
    /// combo members under its prefix.
    ///
    /// # Errors
    /// Unknown node (404) or store failure.
    pub fn delete_node(&mut self, id: &str) -> Result<Node, OpError> {
        let Some(existing) = self.node(id)? else {
            return Err(OpError::message(404, "Provider node not found"));
        };
        self.backup()?;
        self.conn
            .execute("DELETE FROM nodes WHERE id=?1", [id])
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(existing)
    }

    pub(super) fn seal_key(
        &self,
        api_key: &str,
    ) -> Result<(String, String, String, String), OpError> {
        if api_key.is_empty() {
            return Ok((String::new(), String::new(), String::new(), String::new()));
        }
        if !self.vault.enabled() {
            return Err(OpError::message(
                400,
                "Credential vault is disabled. Set ROUTER_MASTER_KEY before storing \
                 provider keys.",
            ));
        }
        let (dek, ciphertext) = self
            .vault
            .seal(api_key)
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok((
            dek,
            ciphertext,
            router_core::sha256::hex_digest(api_key.as_bytes()),
            mask_key(api_key),
        ))
    }

    /// Open one connection's sealed key (C2 routing seam);
    /// keyless rows answer `Ok(None)`, sealed-unopenable is a
    /// named error, material preserved.
    ///
    /// # Errors
    /// Unknown connection (404) or unopenable sealed key.
    pub fn connection_key(&self, id: &str) -> Result<Option<String>, OpError> {
        let row = self.conn.query_row(
            "SELECT apiKeyWrappedDek, apiKeyCiphertext FROM connections WHERE id=?1",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        );
        let (dek, ciphertext) = match row {
            Ok(pair) => pair,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                return Err(OpError::message(404, "Connection not found"));
            }
            Err(e) => return Err(OpError::message(500, &e.to_string())),
        };
        if dek.is_empty() && ciphertext.is_empty() {
            return Ok(None);
        }
        self.vault.open(&dek, &ciphertext).map(Some).map_err(|_| {
            OpError::message(
                503,
                "stored provider key cannot be opened with the current master key",
            )
        })
    }

    /// Complete sealed pairs held here (vault status):
    /// provider-connection keys plus `OAuth`
    /// access/refresh/data pairs. Partial pairs are
    /// corruption, not sealed slots, and do not count.
    #[must_use]
    pub fn sealed_pair_count(&self) -> usize {
        let count = |sql: &str| -> usize {
            self.conn
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .ok()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0)
        };
        let mut total = count(
            "SELECT COUNT(*) FROM connections              WHERE apiKeyWrappedDek != '' AND apiKeyCiphertext != ''",
        );
        let oauth_exists = count(
            "SELECT COUNT(*) FROM sqlite_master              WHERE type='table' AND name='oauth_connections'",
        ) > 0;
        if oauth_exists {
            for (dek, ct) in [
                ("accessWrappedDek", "accessCiphertext"),
                ("refreshWrappedDek", "refreshCiphertext"),
                ("dataWrappedDek", "dataCiphertext"),
            ] {
                total += count(&format!(
                    "SELECT COUNT(*) FROM oauth_connections                      WHERE {dek} != '' AND {ct} != ''"
                ));
            }
        }
        total
    }

    /// Rewrap one sealed pair under `new_key`, naming
    /// partial/corrupt pairs as failures (left identical)
    /// instead of skipping them silently.
    fn rewrap_pair(
        &self,
        label: &str,
        dek: &str,
        ciphertext: &str,
        new_key: &[u8; 32],
        update: impl Fn(&str) -> bool,
        tally: &mut (usize, Vec<String>),
    ) {
        match (dek.is_empty(), ciphertext.is_empty()) {
            (true, true) => {}
            (true, false) | (false, true) => {
                tally.1.push(format!("{label}: partial sealed pair"));
            }
            (false, false) => match self.vault.rewrap(dek, new_key) {
                Ok(next_dek) => {
                    if update(&next_dek) {
                        tally.0 += 1;
                    } else {
                        tally.1.push(format!("{label}: update failed"));
                    }
                }
                Err(_) => tally.1.push(format!("{label}: cannot open sealed key")),
            },
        }
    }

    fn oauth_sealed_rows(&self) -> Result<Vec<OAuthSealedRow>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,accessWrappedDek,accessCiphertext,\
                 refreshWrappedDek,refreshCiphertext,\
                 dataWrappedDek,dataCiphertext FROM oauth_connections",
            )
            .map_err(|e| e.to_string())?;
        let mapped = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        mapped
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// Rewrap every sealed pair under `new_key` (vault
    /// rotate): provider-connection keys and `OAuth`
    /// access/refresh/data tokens. Returns (rewrapped,
    /// failures); failures are named and left identical,
    /// partial pairs included — rotation never silently
    /// skips sealed material it cannot move.
    pub fn rewrap_keys(&mut self, new_key: [u8; 32]) -> (usize, Vec<String>) {
        let mut tally = (0_usize, Vec::new());
        let rows: Result<Vec<(String, String, String)>, String> = (|| {
            let mut stmt = self
                .conn
                .prepare("SELECT id,apiKeyWrappedDek,apiKeyCiphertext FROM connections")
                .map_err(|e| e.to_string())?;
            let mapped = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            mapped
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())
        })();
        match rows {
            Ok(rows) => {
                for (id, dek, ciphertext) in &rows {
                    self.rewrap_pair(
                        &format!("connection {id}"),
                        dek,
                        ciphertext,
                        &new_key,
                        |next| {
                            self.conn
                                .execute(
                                    "UPDATE connections SET apiKeyWrappedDek=?1 WHERE id=?2",
                                    rusqlite::params![next, id],
                                )
                                .is_ok()
                        },
                        &mut tally,
                    );
                }
            }
            Err(_) => tally.1.push("providers store unavailable".to_string()),
        }
        // OAuth sealed tokens/data live in the same store;
        // rotation must move them too or the new master
        // orphans every OAuth connection.
        if self.ensure_oauth_schema().is_err() {
            tally
                .1
                .push("oauth connections: store unavailable".to_string());
            return tally;
        }
        let oauth_rows = self.oauth_sealed_rows();
        match oauth_rows {
            Ok(rows) => {
                for (id, ad, ac, rd, rc, dd, dc) in &rows {
                    for (slot, column, dek, ciphertext) in [
                        ("access", "accessWrappedDek", ad, ac),
                        ("refresh", "refreshWrappedDek", rd, rc),
                        ("data", "dataWrappedDek", dd, dc),
                    ] {
                        self.rewrap_pair(
                            &format!("oauth connection {id} {slot}"),
                            dek,
                            ciphertext,
                            &new_key,
                            |next| {
                                self.conn
                                    .execute(
                                        &format!(
                                            "UPDATE oauth_connections SET {column}=?1 WHERE id=?2"
                                        ),
                                        rusqlite::params![next, id],
                                    )
                                    .is_ok()
                            },
                            &mut tally,
                        );
                    }
                }
            }
            Err(_) => tally
                .1
                .push("oauth connections: store unavailable".to_string()),
        }
        tally
    }
}
