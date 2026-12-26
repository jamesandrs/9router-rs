//! Custom provider node/connection CRUD routes (C1).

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
    with_store!(state, store, {
        op_response(
            store
                .create_connection(&payload, auth, now_ms())
                .map(|conn| json!({ "status": "ok", "success": true, "id": conn.id })),
            200,
        )
    })
}

pub(crate) async fn api_connection_delete(
    State(state): State,
    path: crate::web::Path<String>,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    if crate::dashboard::stub::SYNTHETIC_IDS.contains(&id.as_str()) {
        return crate::gap_response(crate::dashboard::stub::CUSTOM_GAP);
    }
    let result = with_store!(state, store, store.delete_connection(&id));
    match result {
        Ok(pruned_node) => {
            if let Some(node) = pruned_node {
                prune_combos(&state, &node.prefix);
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
    state: &crate::AppState,
    id: &str,
    body: &str,
) -> Response {
    let payload = match parse_payload(body) {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    let auth = auth_on(state);
    with_store!(state, store, {
        op_response(
            store
                .update_connection(id, &payload, auth, now_ms())
                .map(|conn| {
                    json!({
                        "status": "ok",
                        "success": true,
                        "id": conn.id,
                        "isActive": conn.is_active,
                    })
                }),
            200,
        )
    })
}
