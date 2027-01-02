use serde_json::{Map, Value, json};

use super::store::{Store, flag, random_hex, text};
use super::{Connection, Node, OpError, check_base_url};
use crate::dashboard::api::format_rfc3339;

/// Per-connection account id from the payload: top
/// level or `providerSpecificData.accountId` (the
/// dashboard add form's shape). Empty = not sent.
fn payload_account_id(payload: &Map<String, Value>) -> String {
    let direct = text(payload, "accountId");
    if !direct.is_empty() {
        return direct;
    }
    payload
        .get("providerSpecificData")
        .and_then(Value::as_object)
        .map_or_else(String::new, |psd| text(psd, "accountId"))
}

/// Client-sent base URL (top level or psd), trimmed.
/// Empty = not sent.
fn payload_base_url(payload: &Map<String, Value>) -> String {
    let direct = text(payload, "baseUrl");
    if !direct.is_empty() {
        return direct;
    }
    payload
        .get("providerSpecificData")
        .and_then(Value::as_object)
        .map_or_else(String::new, |psd| text(psd, "baseUrl"))
}

/// Ollama Local create/update gate: the exact loopback
/// base is server-owned, so a client `baseUrl` naming
/// anything else is refused (the exact base itself is
/// ignored), and connecting needs the explicit
/// per-connection opt-in AND dashboard login on —
/// named here, and re-judged by `check_base_url`.
fn check_keyless_local(
    node: &Node,
    payload: &Map<String, Value>,
    allow_private: bool,
    auth_on: bool,
) -> Result<bool, OpError> {
    // OVHcloud optional key: locked public base, no
    // private-networking opt-in or login gate; a
    // client baseUrl naming anything else is refused
    // (direct lane, never a relay). Not keyless: a
    // sent key is sealed like any API-key connection,
    // blank stays anonymous.
    if let Some(row) = super::builtin::row_for_node(node).filter(|row| row.optional_api_key) {
        let sent = payload_base_url(payload);
        if !sent.is_empty() && sent != super::builtin::OVH_BASE_URL {
            return Err(OpError::message(400, row.locked_base_message()));
        }
        return Ok(false);
    }
    let keyless = super::builtin::row_for_node(node).is_some_and(|row| row.keyless_local);
    if !keyless {
        return Ok(false);
    }
    let sent = payload_base_url(payload);
    if !sent.is_empty() && sent != super::builtin::OLLAMA_LOCAL_BASE {
        return Err(OpError::message(400, super::builtin::OLLAMA_LOCAL_LOCKED));
    }
    if !(allow_private && auth_on) {
        return Err(OpError::message(
            400,
            "Ollama Local requires allowPrivateNetworking opt-in with dashboard login on",
        ));
    }
    Ok(true)
}

/// Account id a create must store for this node:
/// Cloudflare requires a valid one; every other node
/// stores empty (a stray accountId is ignored, never
/// spliced into a URL).
/// Account id an update must store: a sent value
/// replaces (validated for Cloudflare), blank/absent
/// preserves — the edit form may not carry it.
fn update_account_id(
    node: &Node,
    payload: &Map<String, Value>,
    existing: &str,
) -> Result<String, OpError> {
    let sent = payload_account_id(payload);
    if sent.is_empty() {
        Ok(existing.to_string())
    } else if super::builtin::row_for_node(node).is_some_and(|row| row.needs_account_id()) {
        super::builtin::cloudflare_base_url(&sent)
            .map_err(|message| OpError::message(400, &message))?;
        Ok(sent)
    } else {
        Ok(existing.to_string())
    }
}

fn create_account_id(node: &Node, payload: &Map<String, Value>) -> Result<String, OpError> {
    if super::builtin::row_for_node(node).is_some_and(|row| row.needs_account_id()) {
        let account_id = payload_account_id(payload);
        // cloudflare_base_url is the validator: exact
        // template + bounded word-character account id.
        super::builtin::cloudflare_base_url(&account_id)
            .map_err(|message| OpError::message(400, &message))?;
        Ok(account_id)
    } else {
        Ok(String::new())
    }
}

impl Store {
    fn connection(&self, id: &str) -> Result<Option<Connection>, OpError> {
        Ok(self.connections()?.into_iter().find(|conn| conn.id == id))
    }

    fn resolve_create_node(
        &mut self,
        payload: &Map<String, Value>,
        now_ms: i64,
    ) -> Result<Node, OpError> {
        let provider = text(payload, "provider");
        if provider.is_empty() {
            return Err(OpError::message(400, "Provider is required"));
        }
        let auth_type = text(payload, "authType")
            .to_ascii_lowercase()
            .replace(['-', '_'], "");
        // Dashboard spellings for a key credential: the custom-node
        // modal historically sent "compatible" (its node kind, not an
        // auth kind), which this gate refused — adding an API key to
        // a custom provider always 501'd. Accept every key spelling
        // (case/separator-insensitive: apikey/api-key/api_key/apiKey);
        // OAuth/cookie lanes keep their named refusal.
        if !matches!(auth_type.as_str(), "" | "apikey" | "compatible") {
            return Err(OpError::message(
                501,
                "only API-key custom connections are supported; OAuth is not in scope",
            ));
        }
        // Built-in API-key provider (gemini/google,
        // tokenharbor): seed its internal node from the
        // registry on first use, then the custom path.
        // The internal node-id spelling
        // (`openai-compatible-chat-cf`) resolves to the
        // same row, seeded or not — a create keyed by it
        // 501'd before first seeding.
        let builtin_row = super::builtin::builtin(&provider).or_else(|| {
            provider
                .strip_prefix("openai-compatible-chat-")
                .and_then(super::builtin::builtin)
        });
        if let Some(row) = builtin_row {
            let node = self.ensure_builtin_node(row, now_ms)?;
            if let Some(pool) = payload.get("proxyPoolId").and_then(Value::as_str) {
                let pool = pool.trim();
                if !pool.is_empty() && pool != "__none__" {
                    return Err(OpError::message(400, "Proxy pool not found"));
                }
            }
            return Ok(node);
        }
        // Custom node by id, or by its model prefix
        // (case-insensitive, like prefix conflicts and
        // the provider-models route): a create keyed by
        // prefix 501'd even though the node exists.
        let found = match self.node(&provider)? {
            Some(node) => Some(node),
            None => self
                .nodes()?
                .into_iter()
                .find(|node| node.prefix.eq_ignore_ascii_case(&provider)),
        };
        let Some(node) = found else {
            if provider.starts_with("openai-compatible")
                || provider.starts_with("anthropic-compatible")
            {
                return Err(OpError::message(404, "Provider node not found"));
            }
            return Err(OpError::message(501, crate::dashboard::stub::CUSTOM_GAP));
        };
        if let Some(pool) = payload.get("proxyPoolId").and_then(Value::as_str) {
            let pool = pool.trim();
            if !pool.is_empty() && pool != "__none__" {
                return Err(OpError::message(400, "Proxy pool not found"));
            }
        }
        Ok(node)
    }

    fn check_duplicate_key(
        &mut self,
        node_id: &str,
        hash: &str,
        replace: bool,
    ) -> Result<(), OpError> {
        if !hash.is_empty() {
            let duplicate: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM connections WHERE nodeId=?1 AND apiKeyHash=?2",
                    rusqlite::params![node_id, hash],
                    |r| r.get(0),
                )
                .ok();
            if let Some(duplicate_id) = duplicate {
                if replace {
                    self.backup()?;
                    self.conn
                        .execute("DELETE FROM connections WHERE id=?1", [&duplicate_id])
                        .map_err(|e| OpError::message(500, &e.to_string()))?;
                } else {
                    return Err(OpError {
                        status: 409,
                        body: json!({
                            "error": "This API key is already connected to this provider",
                            "code": "duplicate",
                            "existingId": duplicate_id,
                        }),
                    });
                }
            }
        }
        Ok(())
    }

    /// `POST /api/connections` for a custom node: psd is
    /// rebuilt from the node server-side (client node-owned
    /// keys untrusted), key vault-sealed, name/duplicate
    /// conflicts 409 unless overwrite/replace.
    ///
    /// # Errors
    /// Missing provider (400), unknown node (404), non-apikey
    /// auth or catalog provider (501), conflicts (409),
    /// private base without opt-in+auth, vault disabled.
    pub fn create_connection(
        &mut self,
        payload: &Map<String, Value>,
        auth_on: bool,
        now_ms: i64,
    ) -> Result<Connection, OpError> {
        let node = self.resolve_create_node(payload, now_ms)?;
        let allow_private = flag(payload, "allowPrivateNetworking");
        let keyless_local = check_keyless_local(&node, payload, allow_private, auth_on)?;
        let account_id = create_account_id(&node, payload)?;
        check_base_url(&node.base_url, allow_private, auth_on)
            .map_err(|message| OpError::message(400, &message))?;
        let name = {
            let value = text(payload, "name");
            if value.is_empty() {
                node.name.clone()
            } else {
                value
            }
        };
        // Keyless-local: a sent key is ignored, never
        // sealed — the lane has no credential.
        let api_key = if keyless_local {
            String::new()
        } else {
            text(payload, "apiKey")
        };
        let existing = self.connections()?;
        let overwrite = flag(payload, "allowOverwrite") || flag(payload, "overwrite");
        let replace = flag(payload, "replace");
        if let Some(clash) = existing
            .iter()
            .find(|conn| conn.node_id == node.id && conn.name.eq_ignore_ascii_case(&name))
        {
            if overwrite {
                let id = clash.id.clone();
                return self.update_connection(&id, payload, auth_on, now_ms);
            }
            return Err(OpError {
                status: 409,
                body: json!({
                    "error": format!("A connection named \"{}\" already exists", clash.name),
                    "code": "PROVIDER_NAME_CONFLICT",
                    "existingId": clash.id,
                    "existingName": clash.name,
                }),
            });
        }
        let (dek, ciphertext, hash, display) = self.seal_key(&api_key)?;
        self.check_duplicate_key(&node.id, &hash, replace)?;
        // UI creates always send priority:1 — honoring it
        // tied every row and priority order never held.
        // Backend appends max+1; tied legacy rows heal by
        // createdAt first.
        self.heal_connection_priorities(&node.id)?;
        let existing = self.connections()?;
        let priority = existing
            .iter()
            .filter(|conn| conn.node_id == node.id)
            .map(|conn| conn.priority)
            .max()
            .unwrap_or(0)
            + 1;
        let id = random_hex(16)?;
        let stamp = format_rfc3339(now_ms);
        self.backup()?;
        self.conn
            .execute(
                "INSERT INTO connections VALUES \
                 (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                rusqlite::params![
                    id,
                    node.id,
                    name,
                    text(payload, "displayName"),
                    priority,
                    i64::from(
                        keyless_local
                            || !api_key.is_empty()
                            || super::builtin::row_for_node(&node)
                                .is_some_and(|row| row.optional_api_key),
                    ),
                    text(payload, "defaultModel"),
                    i64::from(flag(payload, "ignoreRateLimit")),
                    i64::from(allow_private),
                    dek,
                    ciphertext,
                    hash,
                    display,
                    stamp,
                    stamp,
                    account_id,
                ],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        self.connection(&id)?
            .ok_or_else(|| OpError::message(500, "connection vanished after create"))
    }

    /// `PUT /api/connections/{id}` for a custom connection:
    /// blank apiKey preserves the sealed key; a new key
    /// reseals. Returns `None` when the id is not custom
    /// (caller falls back to the synthetic/gap path).
    ///
    /// # Errors
    /// Name conflict (409), private base without opt-in+auth,
    /// vault disabled on reseal, store failure.
    pub fn update_connection(
        &mut self,
        id: &str,
        payload: &Map<String, Value>,
        auth_on: bool,
        now_ms: i64,
    ) -> Result<Connection, OpError> {
        let Some(existing) = self.connection(id)? else {
            return Err(OpError::message(404, "Connection not found"));
        };
        let node = self
            .node(&existing.node_id)?
            .ok_or_else(|| OpError::message(500, "connection node missing"))?;
        let name = {
            let value = text(payload, "name");
            if value.is_empty() {
                existing.name.clone()
            } else {
                value
            }
        };
        if let Some(clash) = self.connections()?.iter().find(|conn| {
            conn.id != id
                && conn.node_id == existing.node_id
                && conn.name.eq_ignore_ascii_case(&name)
        }) {
            return Err(OpError {
                status: 409,
                body: json!({
                    "error": format!("A connection named \"{}\" already exists", clash.name),
                    "code": "PROVIDER_NAME_CONFLICT",
                    "existingId": clash.id,
                    "existingName": clash.name,
                }),
            });
        }
        let allow_private = if payload.contains_key("allowPrivateNetworking") {
            flag(payload, "allowPrivateNetworking")
        } else {
            existing.allow_private_networking
        };
        let keyless_local = check_keyless_local(&node, payload, allow_private, auth_on)?;
        check_base_url(&node.base_url, allow_private, auth_on)
            .map_err(|message| OpError::message(400, &message))?;
        let account_id = update_account_id(&node, payload, &existing.account_id)?;
        let api_key = if keyless_local {
            String::new()
        } else {
            text(payload, "apiKey")
        };
        let sealed = if api_key.is_empty() {
            None
        } else {
            Some(self.seal_key(&api_key)?)
        };
        self.backup()?;
        let (dek, ciphertext, hash, display) = match sealed {
            Some(parts) => (Some(parts.0), Some(parts.1), Some(parts.2), Some(parts.3)),
            None => (None, None, None, None),
        };
        self.conn
            .execute(
                "UPDATE connections SET name=?1,displayName=?2,priority=?3,isActive=?4,\
                 defaultModel=?5,ignoreRateLimit=?6,allowPrivateNetworking=?7,\
                 apiKeyWrappedDek=COALESCE(?8,apiKeyWrappedDek),\
                 apiKeyCiphertext=COALESCE(?9,apiKeyCiphertext),\
                 apiKeyHash=COALESCE(?10,apiKeyHash),\
                 apiKeyDisplay=COALESCE(?11,apiKeyDisplay),updatedAt=?12,accountId=?14 \
                 WHERE id=?13",
                rusqlite::params![
                    name,
                    update_text(payload, "displayName", &existing.display_name),
                    payload
                        .get("priority")
                        .and_then(Value::as_i64)
                        .filter(|value| *value > 0)
                        .unwrap_or(existing.priority),
                    // Only an explicit isActive enables: a
                    // key-only update on a disabled row used
                    // to force-enable it.
                    i64::from(update_active(payload, existing.is_active)),
                    update_text(payload, "defaultModel", &existing.default_model),
                    i64::from(update_flag(
                        payload,
                        "ignoreRateLimit",
                        existing.ignore_rate_limit
                    )),
                    i64::from(allow_private),
                    dek,
                    ciphertext,
                    hash,
                    display,
                    format_rfc3339(now_ms),
                    id,
                    account_id,
                ],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        if let Some(wanted) = payload
            .get("priority")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0 && *value != existing.priority)
        {
            self.move_connection_priority(id, &existing.node_id, wanted)?;
        } else {
            self.heal_connection_priorities(&existing.node_id)?;
        }
        self.connection(id)?
            .ok_or_else(|| OpError::message(500, "connection vanished after update"))
    }

    /// Whether a custom connection with this id exists.
    ///
    /// # Errors
    /// Store read failure.
    pub fn has_connection(&self, id: &str) -> Result<bool, OpError> {
        Ok(self.connection(id)?.is_some())
    }

    /// `DELETE /api/connections/{id}` (custom). Returns the
    /// node when this was its last connection, so the caller
    /// prunes combo members under the node prefix (Go).
    ///
    /// # Errors
    /// Unknown connection (404) or store failure.
    pub fn delete_connection(&mut self, id: &str) -> Result<Option<Node>, OpError> {
        let Some(existing) = self.connection(id)? else {
            return Err(OpError::message(404, "Connection not found"));
        };
        self.backup()?;
        self.conn
            .execute("DELETE FROM connections WHERE id=?1", [id])
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let remaining = self
            .connections()?
            .iter()
            .filter(|conn| conn.node_id == existing.node_id)
            .count();
        if remaining == 0 {
            return self.node(&existing.node_id);
        }
        Ok(None)
    }
}

fn update_text(payload: &Map<String, Value>, key: &str, current: &str) -> String {
    match payload.get(key).and_then(Value::as_str) {
        Some(value) => value.trim().to_string(),
        None => current.to_string(),
    }
}

fn update_flag(payload: &Map<String, Value>, key: &str, current: bool) -> bool {
    payload
        .get(key)
        .and_then(crate::dashboard::api::parse_media_bool)
        .unwrap_or(current)
}

fn update_active(payload: &Map<String, Value>, current: bool) -> bool {
    update_flag(payload, "isActive", current)
}

impl Store {
    /// Export sections: node/connection views, secrets stripped
    /// (masked display only, never sealed material).
    pub fn export_sections(&self) -> (Value, Value) {
        let nodes = self.nodes().unwrap_or_default();
        let connections = self.connections().unwrap_or_default();
        (
            Value::Array(nodes.iter().map(super::Node::view).collect()),
            Value::Array(
                connections
                    .iter()
                    .filter_map(|conn| {
                        nodes
                            .iter()
                            .find(|node| node.id == conn.node_id)
                            .map(|node| conn.view(node))
                    })
                    .collect(),
            ),
        )
    }

    /// Import export sections as keyless disabled rows;
    /// existing ids/prefixes/names are skipped, never
    /// overwritten. Returns (nodes, connections) imported.
    pub fn import_sections(
        &mut self,
        nodes: &Value,
        connections: &Value,
        auth_on: bool,
        now_ms: i64,
    ) -> (usize, usize) {
        let mut imported_nodes = 0;
        if let Some(rows) = nodes.as_array() {
            for row in rows {
                let Some(map) = row.as_object() else { continue };
                let mut payload = map.clone();
                payload.insert("allowPrivateNetworking".to_string(), json!(auth_on));
                if self.create_node(&payload, auth_on, now_ms).is_ok() {
                    imported_nodes += 1;
                }
            }
        }
        let mut imported_connections = 0;
        if let Some(rows) = connections.as_array() {
            for row in rows {
                let Some(map) = row.as_object() else { continue };
                let mut payload = map.clone();
                payload.remove("apiKey");
                payload.remove("apiKeyMasked");
                if self.create_connection(&payload, auth_on, now_ms).is_ok() {
                    imported_connections += 1;
                }
            }
        }
        (imported_nodes, imported_connections)
    }
}

impl Store {
    /// Renumber one node pool 1..N in the given id order.
    fn renumber_pool(&self, order: &[String]) -> Result<(), OpError> {
        for (index, id) in order.iter().enumerate() {
            self.conn
                .execute(
                    "UPDATE connections SET priority=?1 WHERE id=?2",
                    rusqlite::params![i64::try_from(index + 1).unwrap_or(i64::MAX), id],
                )
                .map_err(|e| OpError::message(500, &e.to_string()))?;
        }
        Ok(())
    }

    /// Heal tied/non-positive priorities in one pool:
    /// `connections()` order is priority, `createdAt`, rowid,
    /// so renumbering preserves the visible order.
    fn heal_connection_priorities(&self, node_id: &str) -> Result<(), OpError> {
        let pool: Vec<Connection> = self
            .connections()?
            .into_iter()
            .filter(|conn| conn.node_id == node_id)
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        let tied = pool
            .iter()
            .any(|conn| conn.priority <= 0 || !seen.insert(conn.priority));
        if tied {
            let order: Vec<String> = pool.into_iter().map(|conn| conn.id).collect();
            self.renumber_pool(&order)?;
        }
        Ok(())
    }

    /// Priority edit: move the row to the wanted 1-based
    /// slot (clamped), renumber the pool around it.
    fn move_connection_priority(
        &self,
        id: &str,
        node_id: &str,
        wanted: i64,
    ) -> Result<(), OpError> {
        self.heal_connection_priorities(node_id)?;
        let mut order: Vec<String> = self
            .connections()?
            .into_iter()
            .filter(|conn| conn.node_id == node_id && conn.id != id)
            .map(|conn| conn.id)
            .collect();
        let slot = usize::try_from(wanted - 1).unwrap_or(0).min(order.len());
        order.insert(slot, id.to_string());
        self.renumber_pool(&order)
    }

    /// Reorder swap inside the node pool, renumber 1..N.
    /// Returns the pool in new order, `None` when unknown.
    ///
    /// # Errors
    /// Store failure.
    pub fn reorder_connection(
        &mut self,
        id: &str,
        direction: &str,
    ) -> Result<Option<Vec<Connection>>, OpError> {
        let Some(target) = self.connection(id)? else {
            return Ok(None);
        };
        self.heal_connection_priorities(&target.node_id)?;
        let mut pool: Vec<Connection> = self
            .connections()?
            .into_iter()
            .filter(|conn| conn.node_id == target.node_id)
            .collect();
        let pos = pool.iter().position(|conn| conn.id == id).unwrap_or(0);
        let swap_with = if direction == "up" {
            pos.checked_sub(1)
        } else if pos + 1 < pool.len() {
            Some(pos + 1)
        } else {
            None
        };
        if let Some(other) = swap_with {
            pool.swap(pos, other);
        }
        self.backup()?;
        let order: Vec<String> = pool.iter().map(|conn| conn.id.clone()).collect();
        self.renumber_pool(&order)?;
        Ok(Some(
            self.connections()?
                .into_iter()
                .filter(|conn| conn.node_id == target.node_id)
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(label: &str) -> (std::path::PathBuf, Store) {
        // Workspace TMPDIR rule: never the 512M /tmp tmpfs.
        let base = std::env::var_os("TMPDIR").map_or_else(
            || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp"),
            std::path::PathBuf::from,
        );
        let dir = base.join(format!(
            "ops-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = Store::open(&dir, router_core::vault::Vault::new([7u8; 32])).expect("open");
        (dir, store)
    }

    fn payload(value: &Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn ui_priority_one_creates_append_and_key_update_keeps_disabled() {
        let (dir, mut store) = temp_store("priority");
        let node = store
            .create_node(
                &payload(&json!({"name":"Mine","prefix":"mine","baseUrl":"https://example.com/v1","urlSuffix":"mine1"})),
                false,
                1_700_000_000_000,
            )
            .expect("node");
        // UI-shaped payload: every create sends priority:1.
        let mut ids = Vec::new();
        for index in 0..3 {
            let conn = store
                .create_connection(
                    &payload(&json!({"provider": node.id, "name": format!("c{index}"),
                        "apiKey": format!("sk-key-{index}-123456"), "priority": 1})),
                    false,
                    1_700_000_000_000 + index * 1000,
                )
                .expect("create");
            ids.push(conn.id);
            assert_eq!(conn.priority, index + 1, "append max+1, ignore UI 1");
        }
        // Disable first; a key-only update must not re-enable.
        store
            .update_connection(
                &ids[0],
                &payload(&json!({"isActive": 0})),
                false,
                1_700_000_010_000,
            )
            .expect("disable");
        let updated = store
            .update_connection(
                &ids[0],
                &payload(&json!({"apiKey": "sk-rotated-123456"})),
                false,
                1_700_000_020_000,
            )
            .expect("key update");
        assert!(!updated.is_active, "key update force-enabled disabled row");
        // Explicit enable still works.
        let updated = store
            .update_connection(
                &ids[0],
                &payload(&json!({"isActive": true})),
                false,
                1_700_000_030_000,
            )
            .expect("enable");
        assert!(updated.is_active);
        // Priority edit renumbers the whole pool.
        store
            .update_connection(
                &ids[2],
                &payload(&json!({"priority": 1})),
                false,
                1_700_000_040_000,
            )
            .expect("priority edit");
        let pool: Vec<(String, i64)> = store
            .connections()
            .expect("connections")
            .into_iter()
            .map(|conn| (conn.id, conn.priority))
            .collect();
        assert_eq!(
            pool,
            vec![
                (ids[2].clone(), 1),
                (ids[0].clone(), 2),
                (ids[1].clone(), 3)
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
