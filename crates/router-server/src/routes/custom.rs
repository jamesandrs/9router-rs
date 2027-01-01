//! Custom provider node/connection CRUD routes (C1) plus
//! the C2a node-state helpers sync/catalog/listing read.

use crate::{
    Json, Response, State, Value, auth_snapshot, fresh_raw, json, now_ms, persist_raw,
    reply_response,
};

fn auth_on(state: &crate::AppState) -> bool {
    auth_snapshot(state).is_ok_and(crate::auth::Snapshot::gate_requires_session)
}

fn op_response(result: Result<Value, crate::providers::OpError>, status: u16) -> Response {
    match result {
        Ok(body) => reply_response(
            status,
            Some("application/json"),
            body.to_string().into_bytes(),
        ),
        Err(error) => reply_response(
            error.status,
            Some("application/json"),
            error.body.to_string().into_bytes(),
        ),
    }
}

fn parse_payload(body: &str) -> Result<serde_json::Map<String, Value>, Box<Response>> {
    if body.trim().is_empty() {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Box::new(reply_response(
            400,
            Some("application/json"),
            json!({ "error": { "message": "invalid JSON" } })
                .to_string()
                .into_bytes(),
        ))),
    }
}

/// Lock the providers store for helpers that cannot use
/// `with_store!` (its early return is a bare `Response`).
fn lock_store(
    state: &crate::AppState,
) -> Result<std::sync::MutexGuard<'_, Option<crate::providers::Store>>, Box<Response>> {
    let guard = state.providers.lock().map_err(|_| {
        Box::new(reply_response(
            500,
            Some("application/json"),
            json!({ "error": { "message": "providers store unavailable" } })
                .to_string()
                .into_bytes(),
        ))
    })?;
    if guard.is_none() {
        let message = state
            .providers_error
            .clone()
            .unwrap_or_else(|| "providers store unavailable".to_string());
        return Err(Box::new(reply_response(
            500,
            Some("application/json"),
            json!({ "error": { "message": message } })
                .to_string()
                .into_bytes(),
        )));
    }
    Ok(guard)
}

macro_rules! with_store {
    ($state:expr, $store:ident, $body:expr) => {{
        let Ok(mut guard) = $state.providers.lock() else {
            return reply_response(
                500,
                Some("application/json"),
                json!({ "error": { "message": "providers store unavailable" } })
                    .to_string()
                    .into_bytes(),
            );
        };
        let Some($store) = guard.as_mut() else {
            let message = $state
                .providers_error
                .clone()
                .unwrap_or_else(|| "providers store unavailable".to_string());
            return reply_response(
                500,
                Some("application/json"),
                json!({ "error": { "message": message } })
                    .to_string()
                    .into_bytes(),
            );
        };
        $body
    }};
}

/// Prune combo members under `prefix/` from raw config
/// (delete semantics; allowlists stay for C2 fail-closed).
fn prune_combos(state: &crate::AppState, prefix: &str) {
    let mut raw = fresh_raw(state);
    let needle = format!("{prefix}/");
    let Some(combos) = raw.get_mut("combos").and_then(Value::as_array_mut) else {
        return;
    };
    let mut changed = false;
    for combo in combos.iter_mut() {
        if let Some(models) = combo.get_mut("models").and_then(Value::as_array_mut) {
            let before = models.len();
            models.retain(|model| {
                !model
                    .as_str()
                    .is_some_and(|model| model.starts_with(&needle))
            });
            changed |= models.len() != before;
        }
    }
    if changed {
        let _ = persist_raw(state, &raw);
    }
}

/// Rewrite combo members + key allowlists on prefix change.
fn rewrite_prefix(state: &crate::AppState, old: &str, new: &str) {
    if old == new {
        return;
    }
    let (old_needle, new_needle) = (format!("{old}/"), format!("{new}/"));
    let mut raw = fresh_raw(state);
    let mut changed = false;
    if let Some(combos) = raw.get_mut("combos").and_then(Value::as_array_mut) {
        for combo in combos.iter_mut() {
            if let Some(models) = combo.get_mut("models").and_then(Value::as_array_mut) {
                for model in models.iter_mut() {
                    if let Some(text) = model.as_str()
                        && let Some(rest) = text.strip_prefix(&old_needle)
                    {
                        *model = json!(format!("{new_needle}{rest}"));
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        let _ = persist_raw(state, &raw);
    }
    if let Ok(mut guard) = state.keys.lock()
        && let Some(store) = guard.as_mut()
    {
        let stamp = crate::dashboard::api::format_rfc3339(now_ms());
        let _ = store.rewrite_allowlists(&stamp, |models| {
            let next: Vec<String> = models
                .iter()
                .map(|model| match model.strip_prefix(&old_needle) {
                    Some(rest) => format!("{new_needle}{rest}"),
                    None => model.clone(),
                })
                .collect();
            (next != models).then_some(next)
        });
    }
}

pub(crate) async fn api_provider_nodes(State(state): State) -> Response {
    with_store!(state, store, {
        op_response(
            store.nodes().map(
                |nodes| json!({ "nodes": nodes.iter().map(crate::providers::Node::view).collect::<Vec<_>>() }),
            ),
            200,
        )
    })
}

pub(crate) async fn api_provider_node_create(State(state): State, body: String) -> Response {
    let payload = match parse_payload(&body) {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    let auth = auth_on(&state);
    with_store!(state, store, {
        op_response(
            store
                .create_node(&payload, auth, now_ms())
                .map(|node| json!({ "node": node.view() })),
            201,
        )
    })
}

pub(crate) async fn api_provider_node_update(
    State(state): State,
    path: crate::web::Path<String>,
    body: String,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    let payload = match parse_payload(&body) {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    let auth = auth_on(&state);
    let result = with_store!(state, store, {
        store.update_node(&id, &payload, auth, now_ms())
    });
    match result {
        Ok((node, old_prefix)) => {
            rewrite_prefix(&state, &old_prefix, &node.prefix);
            // Base URL / type / prefix edit: the synced list
            // describes the old endpoint — resync now, not
            // at the next due tick.
            if custom_nodes(&state)
                .iter()
                .any(|(n, enabled)| n.id == node.id && *enabled)
            {
                spawn_node_sync(&state, &node.id);
            }
            Json(json!({ "node": node.view() })).into_response()
        }
        Err(error) => op_response(Err(error), 200),
    }
}

pub(crate) async fn api_provider_node_delete(
    State(state): State,
    path: crate::web::Path<String>,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    let result = with_store!(state, store, store.delete_node(&id));
    match result {
        Ok(node) => {
            prune_combos(&state, &node.prefix);
            evict_model_cache(&state, &node.id);
            sentinel_allowlists(&state, &node.prefix);
            drop_disabled_bucket(&state, &node.prefix);
            Json(json!({ "success": true, "id": node.id })).into_response()
        }
        Err(error) => op_response(Err(error), 200),
    }
}

pub(crate) async fn api_connection_create(State(state): State, body: String) -> Response {
    let payload = match parse_payload(&body) {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    let auth = auth_on(&state);
    let result = with_store!(state, store, {
        store.create_connection(&payload, auth, now_ms())
    });
    match result {
        Ok(conn) => {
            // C2a: a fresh (active) connection syncs its
            // node's models in the background; the create
            // response never waits on the upstream.
            if conn.is_active {
                spawn_node_sync(&state, &conn.node_id);
            }
            Json(json!({ "status": "ok", "success": true, "id": conn.id })).into_response()
        }
        Err(error) => op_response(Err(error), 200),
    }
}

/// Node delete: key allowlists scoped under the prefix fail
/// closed on the `{prefix}/__deleted__` sentinel (C2a) —
/// never emptied into allow-all, never widened to a lane.
fn sentinel_allowlists(state: &crate::AppState, prefix: &str) {
    let needle = format!("{prefix}/");
    let sentinel = format!("{prefix}/__deleted__");
    if let Ok(mut guard) = state.keys.lock()
        && let Some(store) = guard.as_mut()
    {
        let stamp = crate::dashboard::api::format_rfc3339(now_ms());
        let _ = store.rewrite_allowlists(&stamp, |models| {
            if !models.iter().any(|model| model.starts_with(&needle)) {
                return None;
            }
            let mut next: Vec<String> = Vec::new();
            for model in models {
                let entry = if model.starts_with(&needle) {
                    sentinel.clone()
                } else {
                    model.clone()
                };
                if !next.contains(&entry) {
                    next.push(entry);
                }
            }
            Some(next)
        });
    }
}

/// Node delete: its `disabledModels` bucket goes with it
/// (the prefix may be reused by a later node).
fn drop_disabled_bucket(state: &crate::AppState, prefix: &str) {
    let mut raw = fresh_raw(state);
    if let Some(buckets) = raw.get_mut("disabledModels").and_then(Value::as_object_mut)
        && buckets.remove(prefix).is_some()
    {
        let _ = persist_raw(state, &raw);
    }
}

/// Background model sync for one custom node (single-flight
/// inside `sync_lane`; failure keeps last-good + named error
/// in the cache view, never the create response).
pub(crate) fn spawn_node_sync(state: &std::sync::Arc<crate::AppState>, node_id: &str) {
    let state = state.clone();
    let node_id = node_id.to_string();
    tokio::spawn(async move {
        if crate::routes::sync::sync_lane(&state, &node_id)
            .await
            .is_ok()
        {
            crate::routes::sync::prune_dead_models(&state, "sync");
        }
    });
}

/// Drop a deleted node's model-sync cache entry and persist
/// (its prefix may be reused by a later node; stale models
/// must not resurrect under it).
fn evict_model_cache(state: &crate::AppState, node_id: &str) {
    if let Ok(mut store) = state.model_sync.lock()
        && store.providers.remove(node_id).is_some()
        && let Err(error) = store.save(&state.data_dir)
    {
        tracing::warn!(%error, node_id, "provider-models cache save failed");
    }
}

/// Every custom node with its enabled flag (enabled = at
/// least one active connection, C2a decision), creation
/// order. Empty when the store is unavailable.
pub(crate) fn custom_nodes(state: &crate::AppState) -> Vec<(crate::providers::Node, bool)> {
    let Ok(guard) = state.providers.lock() else {
        return Vec::new();
    };
    let Some(store) = guard.as_ref() else {
        return Vec::new();
    };
    let (Ok(nodes), Ok(connections)) = (store.nodes(), store.connections()) else {
        return Vec::new();
    };
    nodes
        .into_iter()
        .map(|node| {
            let enabled = connections
                .iter()
                .any(|conn| conn.node_id == node.id && conn.is_active);
            (node, enabled)
        })
        .collect()
}

/// Resolve a provider spelling to a custom node: node id,
/// model prefix (case-insensitive, like prefix conflicts),
/// or a custom connection id (the provider-models route is
/// keyed by connection). Returns `(node, enabled)`.
pub(crate) fn resolve_custom_node(
    state: &crate::AppState,
    provider: &str,
) -> Option<(crate::providers::Node, bool)> {
    let provider = provider.trim();
    if provider.is_empty() {
        return None;
    }
    let nodes = custom_nodes(state);
    if let Some(found) = nodes
        .iter()
        .find(|(node, _)| node.id == provider || node.prefix.eq_ignore_ascii_case(provider))
    {
        return Some(found.clone());
    }
    let node_id = state.providers.lock().ok().and_then(|guard| {
        guard.as_ref().and_then(|store| {
            store
                .connections()
                .ok()?
                .into_iter()
                .find(|conn| conn.id == provider)
                .map(|conn| conn.node_id)
        })
    })?;
    nodes.into_iter().find(|(node, _)| node.id == node_id)
}

pub(crate) async fn api_connection_delete(
    State(state): State,
    path: crate::web::Path<String>,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    if crate::dashboard::stub::SYNTHETIC_IDS.contains(&id.as_str()) {
        return crate::gap_response(crate::dashboard::stub::CUSTOM_GAP);
    }
    // OAuth accounts live in their own table; the custom
    // delete would 404 them (Harry: cannot disable/delete
    // auth accounts — update fell into the Zen/Kilo gap).
    if is_oauth_connection(&state, &id) {
        return with_store!(state, store, {
            op_response(
                store
                    .oauth_delete_connection(&id)
                    .map(|_| json!({ "status": "ok", "success": true, "id": id })),
                200,
            )
        });
    }
    let result = with_store!(state, store, store.delete_connection(&id));
    match result {
        Ok(pruned_node) => {
            if let Some(node) = pruned_node {
                // Last connection gone (C2b): same fail-closed
                // treatment as node delete for combos and key
                // allowlists. The node row/cache/disabled
                // bucket stay — a new connection revives it.
                prune_combos(&state, &node.prefix);
                sentinel_allowlists(&state, &node.prefix);
            }
            Json(json!({ "status": "ok", "success": true, "id": id })).into_response()
        }
        Err(error) => op_response(Err(error), 200),
    }
}

/// Custom rows for `GET /api/connections` (sanitized).
pub(crate) fn custom_connection_rows(state: &crate::AppState) -> Vec<Value> {
    let Ok(guard) = state.providers.lock() else {
        return Vec::new();
    };
    let Some(store) = guard.as_ref() else {
        return Vec::new();
    };
    let (Ok(nodes), Ok(connections)) = (store.nodes(), store.connections()) else {
        return Vec::new();
    };
    connections
        .iter()
        .filter_map(|conn| {
            nodes
                .iter()
                .find(|node| node.id == conn.node_id)
                .map(|node| conn.view(node))
        })
        .collect()
}

/// Whether `id` is a custom connection (update dispatch).
pub(crate) fn is_custom_connection(state: &crate::AppState, id: &str) -> bool {
    state.providers.lock().is_ok_and(|guard| {
        guard
            .as_ref()
            .is_some_and(|store| store.has_connection(id).unwrap_or(false))
    })
}

pub(crate) fn api_custom_connection_update(
    state: &std::sync::Arc<crate::AppState>,
    id: &str,
    body: &str,
) -> Response {
    let payload = match parse_payload(body) {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    let auth = auth_on(state);
    let result = with_store!(state, store, {
        store.update_connection(id, &payload, auth, now_ms())
    });
    match result {
        Ok(conn) => {
            // Enable / key rotation: sync this node's
            // /models now (create already did; an existing
            // connection toggled back on never did, so its
            // list stayed whatever manual import left).
            if conn.is_active {
                spawn_node_sync(state, &conn.node_id);
            }
            Json(json!({
                "status": "ok",
                "success": true,
                "id": conn.id,
                "isActive": conn.is_active,
            }))
            .into_response()
        }
        Err(error) => op_response(Err(error), 200),
    }
}

/// Provider lane of an `OAuth` connection id, when the
/// row exists (provider-models dispatch: the picker asks
/// per connection, `kiro-<hash>`, not per provider).
pub(crate) fn oauth_connection_provider(state: &crate::AppState, id: &str) -> Option<String> {
    state.providers.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .and_then(|store| store.oauth_provider(id).ok().flatten())
    })
}

/// Whether `id` is an `OAuth` connection (update dispatch).
pub(crate) fn is_oauth_connection(state: &crate::AppState, id: &str) -> bool {
    state.providers.lock().is_ok_and(|guard| {
        guard
            .as_ref()
            .is_some_and(|store| store.has_oauth_connection(id).unwrap_or(false))
    })
}

/// `PUT /api/connections/{id}` for an `OAuth` account
/// (enable/disable, rename, priority).
pub(crate) fn api_oauth_connection_update(
    state: &crate::AppState,
    id: &str,
    body: &str,
) -> Response {
    let payload = match parse_payload(body) {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    with_store!(state, store, {
        op_response(
            store
                .oauth_update_connection(id, &payload, now_ms())
                .and_then(|active| {
                    active.map_or_else(
                        || {
                            Err(crate::providers::OpError::message(
                                404,
                                "Connection not found",
                            ))
                        },
                        |is_active| {
                            Ok(json!({
                                "status": "ok",
                                "success": true,
                                "id": id,
                                "isActive": is_active,
                            }))
                        },
                    )
                }),
            200,
        )
    })
}

/// `POST /api/connections/{id}/reorder` for an `OAuth`
/// account; `None` when the id is not `OAuth` (caller falls
/// back to the synthetic lanes).
pub(crate) fn api_oauth_connection_reorder(
    state: &crate::AppState,
    id: &str,
    body: &str,
) -> Option<Response> {
    if !is_oauth_connection(state, id) {
        return None;
    }
    let payload = match parse_payload(body) {
        Ok(payload) => payload,
        Err(response) => return Some(*response),
    };
    let direction = payload
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if direction != "up" && direction != "down" {
        return Some(reply_response(
            400,
            Some("application/json"),
            json!({ "error": { "message": "direction must be \"up\" or \"down\"" } })
                .to_string()
                .into_bytes(),
        ));
    }
    let mut guard = match lock_store(state) {
        Ok(guard) => guard,
        Err(response) => return Some(*response),
    };
    let store = guard.as_mut().expect("lock_store checked");
    Some(op_response(
        store
            .oauth_reorder_connection(id, &direction, now_ms())
            .map(|rows| {
                json!({
                    "status": "ok",
                    "id": id,
                    "connections": rows.unwrap_or_default(),
                })
            }),
        200,
    ))
}

/// `POST /api/connections/{id}/reorder` for an API-key /
/// custom connection: swap inside its node pool and
/// renumber 1..N through the normal update path.
/// `None` when the id is not a custom connection.
pub(crate) fn api_custom_connection_reorder(
    state: &crate::AppState,
    id: &str,
    body: &str,
) -> Option<Response> {
    if !is_custom_connection(state, id) {
        return None;
    }
    let payload = match parse_payload(body) {
        Ok(payload) => payload,
        Err(response) => return Some(*response),
    };
    let direction = payload
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if direction != "up" && direction != "down" {
        return Some(reply_response(
            400,
            Some("application/json"),
            json!({ "error": { "message": "direction must be \"up\" or \"down\"" } })
                .to_string()
                .into_bytes(),
        ));
    }
    let auth = auth_on(state);
    let mut guard = match lock_store(state) {
        Ok(guard) => guard,
        Err(response) => return Some(*response),
    };
    let store = guard.as_mut().expect("lock_store checked");
    Some({
        let outcome = (|| -> Result<Value, crate::providers::OpError> {
            let all = store.connections()?;
            let target = all
                .iter()
                .find(|conn| conn.id == id)
                .ok_or_else(|| crate::providers::OpError::message(404, "Connection not found"))?;
            let node_id = target.node_id.clone();
            let mut pool: Vec<_> = all
                .into_iter()
                .filter(|conn| conn.node_id == node_id)
                .collect();
            pool.sort_by_key(|conn| conn.priority);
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
            let node = store.node(&node_id)?.ok_or_else(|| {
                crate::providers::OpError::message(500, "connection node missing")
            })?;
            let mut rows = Vec::new();
            for (index, conn) in pool.iter().enumerate() {
                let mut patch = serde_json::Map::new();
                patch.insert(
                    "priority".to_string(),
                    json!(i64::try_from(index + 1).unwrap_or(i64::MAX)),
                );
                let updated = store.update_connection(&conn.id, &patch, auth, now_ms())?;
                rows.push(updated.view(&node));
            }
            Ok(json!({ "status": "ok", "id": id, "connections": rows }))
        })();
        op_response(outcome, 200)
    })
}
