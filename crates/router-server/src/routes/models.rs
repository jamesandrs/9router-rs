//! Model inventory reads, console reads, catalog fetch.
//! Custom-node models (C2a) append in these handlers; the
//! pure dashboard views stay lane-only.

use crate::{
    AppState, BTreeMap, Json, ModelDef, Response, State, Uri, Value, catalog_snapshot, dashboard,
    fresh_stored, json, model_sync_view, now_ms, pricing_snapshot, raw_config_map, reply_response,
    sse_response, synced_snapshot, web,
};

pub(crate) fn models_inputs(
    state: &AppState,
) -> (
    Vec<ModelDef>,
    Vec<router_core::config_store::Combo>,
    serde_json::Map<String, Value>,
) {
    let stored = fresh_stored(state);
    let mut raw = raw_config_map(&stored);
    // Custom caps rows key providerAlias=node id while
    // catalog source=prefix; resolver needs node map.
    raw.insert(
        "providerNodes".into(),
        Value::Array(
            crate::routes::custom::custom_nodes(state)
                .iter()
                .map(|(node, _)| json!({ "id": node.id, "prefix": node.prefix }))
                .collect(),
        ),
    );
    (catalog_snapshot(state), stored.combos.clone(), raw)
}

pub(crate) async fn api_models_inventory(State(state): State) -> Json<Value> {
    let (catalog, combos, raw) = models_inputs(&state);
    let mut view = crate::dashboard::models::inventory_view(&catalog, &combos, &raw);
    append_custom_inventory(&state, &catalog, &raw, &mut view);
    // U2 overlay: real lane active state + per-lane sync
    // source/stale/count so the UI shows where each list
    // came from (synced vs stale vs static fallback).
    let sync = model_sync_view(&state);
    if let Some(providers) = view.get_mut("providers").and_then(Value::as_array_mut) {
        for group in providers.iter_mut() {
            let lane = group
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(lane_sync) = sync
                .get("providers")
                .and_then(|providers| providers.get(&lane))
            {
                group["sync"] = lane_sync.clone();
                if let Some(enabled) = lane_sync.get("enabled") {
                    group["active"] = enabled.clone();
                }
            }
        }
    }
    view["modelSync"] = sync;
    Json(view)
}

pub(crate) async fn api_models_routable(State(state): State) -> Json<Value> {
    let (catalog, combos, raw) = models_inputs(&state);
    let mut view = crate::dashboard::models::routable_view(&catalog, &combos, &raw);
    if let Some(models) = view.get_mut("models").and_then(Value::as_array_mut) {
        for model in custom_catalog_models(&state, &catalog) {
            if !custom_disabled(&raw, model)
                && !models.iter().any(|seen| seen.as_str() == Some(&model.id))
            {
                models.push(json!(model.id));
            }
        }
    }
    Json(view)
}

pub(crate) async fn api_models_list(State(state): State) -> Json<Value> {
    let (catalog, combos, raw) = models_inputs(&state);
    let user = pricing_snapshot(&state);
    let synced = synced_snapshot(&state);
    let mut view =
        crate::dashboard::models::models_list_view(&catalog, &combos, &raw, &user, &synced);
    let mut entries = Vec::new();
    for model in custom_catalog_models(&state, &catalog) {
        if custom_disabled(&raw, model) {
            continue;
        }
        let resolved = crate::dashboard::models::resolve_caps(model, &raw, &synced);
        let mut entry = json!({
            "id": model.id,
            "object": "model",
            "owned_by": model.source,
            "capabilities": crate::dashboard::models::resolved_capabilities_value(&resolved),
            "context_length": resolved.context,
            "max_completion_tokens": resolved.output,
            "thinking_levels": resolved.efforts,
        });
        // Pricing unknown = omitted ($0 existing behavior);
        // a user overlay row keyed prefix/bare still prices.
        let bare = model
            .id
            .strip_prefix(&format!("{}/", model.source))
            .unwrap_or(&model.id);
        if let Some(pricing) =
            crate::dashboard::models::model_pricing_value(&model.source, bare, &user, &synced)
        {
            entry["pricing"] = pricing;
        }
        entries.push(entry);
    }
    let enabled_nodes = crate::routes::custom::custom_nodes(&state)
        .iter()
        .filter(|(_, enabled)| *enabled)
        .count();
    if enabled_nodes > 0 {
        view["connections"] = json!(2 + enabled_nodes);
    }
    if !entries.is_empty() {
        for key in ["data", "models"] {
            if let Some(list) = view.get_mut(key).and_then(Value::as_array_mut) {
                list.extend(entries.iter().cloned());
            }
        }
    }
    Json(view)
}

pub(crate) async fn api_models_meta(State(state): State) -> Json<Value> {
    let (catalog, _, raw) = models_inputs(&state);
    let mut view = crate::dashboard::models::meta_view(&catalog, &raw, &synced_snapshot(&state));
    if let Some(meta) = view.get_mut("meta").and_then(Value::as_object_mut) {
        for (node, _) in crate::routes::custom::custom_nodes(&state) {
            for model in catalog.iter().filter(|m| m.source == node.prefix) {
                let resolved =
                    crate::dashboard::models::resolve_caps(model, &raw, &synced_snapshot(&state));
                let entry = json!({
                    "provider": node.prefix,
                    "model": model.id,
                    "ttftMs": 0,
                    "totalMs": 0,
                    "samples": 0,
                    "contextWindow": resolved.context,
                    "maxOutput": resolved.output,
                    "kind": model.kind,
                    "vision": resolved.vision(),
                    "reasoning": resolved.reasoning(),
                    "tools": resolved.tools(),
                    "thinkingLevels": resolved.efforts,
                    "audioInput": model.input.iter().any(|input| input == "audio"),
                });
                meta.insert(format!("{}|{}", node.prefix, model.id), entry.clone());
                meta.insert(format!("{}|{}", node.id, model.id), entry);
            }
        }
    }
    Json(view)
}

pub(crate) async fn api_models_disabled(State(state): State) -> Json<Value> {
    let (_, _, raw) = models_inputs(&state);
    Json(crate::dashboard::models::disabled_view(&raw))
}

pub(crate) async fn api_models_alias(State(state): State) -> Json<Value> {
    let (_, _, raw) = models_inputs(&state);
    Json(crate::dashboard::models::alias_view(&raw))
}

pub(crate) async fn api_models_custom(State(state): State) -> Json<Value> {
    let (_, _, raw) = models_inputs(&state);
    Json(crate::dashboard::models::custom_view(&raw))
}

pub(crate) async fn api_models_deprecations(State(state): State, uri: Uri) -> Json<Value> {
    let (_, _, raw) = models_inputs(&state);
    let provider = dashboard::query_get(uri.query(), "provider");
    Json(crate::dashboard::models::deprecations_view(&raw, &provider))
}

pub(crate) async fn api_models_health(State(state): State) -> Json<Value> {
    let (_, _, raw) = models_inputs(&state);
    Json(crate::dashboard::models::health_view(&raw))
}

pub(crate) async fn api_models_caps(State(state): State, uri: Uri) -> Response {
    let (catalog, _, raw) = models_inputs(&state);
    let provider = dashboard::query_get(uri.query(), "provider");
    // Custom node (id or prefix): caps from its synced list,
    // keyed by the published prefixed id (bare alias too).
    if let Some((node, _)) = crate::routes::custom::resolve_custom_node(&state, &provider) {
        // Synced rows plus manual-only custom rows, one
        // resolver for both.
        let caps = crate::dashboard::models::custom_node_caps(
            &catalog,
            &raw,
            &node.id,
            &node.prefix,
            &synced_snapshot(&state),
        );
        // Same canonical identity as provider-models:
        // built-in nodes report the catalog id, not the
        // internal node id, once seeded.
        let provider = crate::providers::builtin::provider_id_for_node(&node);
        return Json(json!({ "provider": provider, "caps": caps })).into_response();
    }
    let (status, view) =
        crate::dashboard::models::caps_view(&catalog, &raw, &provider, &synced_snapshot(&state));
    reply_response(
        status,
        Some("application/json"),
        view.to_string().into_bytes(),
    )
}

pub(crate) async fn api_models_route_check(State(state): State, uri: Uri) -> Response {
    let (catalog, combos, raw) = models_inputs(&state);
    let id = dashboard::query_get(uri.query(), "id");
    // Custom prefixed id: routable iff the node is enabled
    // and the model is in its synced list (catalog snapshot
    // already encodes both).
    if let Some((prefix, _)) = id.trim().split_once('/')
        && let Some((node, _)) = crate::routes::custom::resolve_custom_node(&state, prefix)
        && node.prefix == prefix
    {
        let routable = catalog.iter().any(|model| model.id == id.trim());
        let provider = crate::providers::builtin::provider_id_for_node(&node);
        let view = if routable {
            json!({ "routable": true, "provider": provider })
        } else {
            json!({ "routable": false, "provider": provider, "reason": "unresolved" })
        };
        return Json(view).into_response();
    }
    let (status, view) = crate::dashboard::models::route_check_view(&catalog, &combos, &raw, &id);
    reply_response(
        status,
        Some("application/json"),
        view.to_string().into_bytes(),
    )
}

pub(crate) fn console_log_path(state: &AppState) -> std::path::PathBuf {
    state.data_dir.join("9router-rs.log")
}

pub(crate) async fn api_console_logs(State(state): State, uri: Uri) -> Json<Value> {
    let limit = dashboard::query_get(uri.query(), "limit")
        .parse::<usize>()
        .unwrap_or(0);
    Json(crate::dashboard::models::console_logs_view(
        &console_log_path(&state),
        limit,
        now_ms(),
    ))
}

pub(crate) async fn api_console_level(State(state): State) -> Json<Value> {
    // Dashboard-set level wins; else first RUST_LOG
    // directive's level (or the bare level), default info.
    if let Ok(level) = state.console_level.lock()
        && let Some(level) = level.as_deref()
    {
        return Json(crate::dashboard::models::console_level_view(level));
    }
    let raw = std::env::var("RUST_LOG").unwrap_or_default();
    let level = raw
        .split(',')
        .next()
        .and_then(|directive| directive.rsplit('=').next())
        .unwrap_or("info");
    Json(crate::dashboard::models::console_level_view(level))
}

pub(crate) async fn api_console_stream(State(state): State) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let path = console_log_path(&state);
        let mut seen: Vec<String> = Vec::new();
        let mut ticks: u64 = 0;
        let mut epoch = state.console_clear_epoch.lock().map_or(0, |e| *e);
        loop {
            let current_epoch = state.console_clear_epoch.lock().map_or(0, |e| *e);
            if current_epoch != epoch {
                epoch = current_epoch;
                seen = Vec::new();
                if tx
                    .send(Ok(web::Bytes::from(
                        crate::dashboard::models::console_stream_clear_frame(),
                    )))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let tail = crate::dashboard::models::console_log_tail(&path, 200);
            let fresh: Vec<String> = if tail.len() >= seen.len() && tail[..seen.len()] == seen[..] {
                tail[seen.len()..].to_vec()
            } else {
                tail.clone()
            };
            if ticks == 0 {
                let entries = crate::dashboard::models::console_entries_from_lines(
                    &tail,
                    &crate::dashboard::api::format_rfc3339(now_ms()),
                );
                if let Some(frame) = crate::dashboard::models::console_stream_init_frame(&entries)
                    && tx.send(Ok(web::Bytes::from(frame))).await.is_err()
                {
                    return;
                }
            } else {
                for line in &fresh {
                    let entries = crate::dashboard::models::console_entries_from_lines(
                        std::slice::from_ref(line),
                        &crate::dashboard::api::format_rfc3339(now_ms()),
                    );
                    for entry in &entries {
                        let frame = crate::dashboard::models::console_stream_line_frame(entry);
                        if tx.send(Ok(web::Bytes::from(frame))).await.is_err() {
                            return;
                        }
                    }
                }
                if fresh.is_empty()
                    && ticks.is_multiple_of(25)
                    && tx.send(Ok(web::Bytes::from(": ping\n\n"))).await.is_err()
                {
                    return;
                }
            }
            seen = tail;
            ticks += 1;
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
    sse_response(rx)
}

pub(crate) async fn api_model_breakers(State(state): State) -> Json<Value> {
    let cooldowns = state
        .cooldowns
        .lock()
        .map_or_default(|guard| guard.snapshot());
    Json(crate::dashboard::models::model_breakers_view(
        &cooldowns,
        &catalog_snapshot(&state),
        now_ms(),
    ))
}

/// Availability for routing/`/v1/models`: the synced
/// snapshot, never a network fetch on the request path
/// (U2). The background loop (auto toggle + interval) and
/// manual sync endpoints refresh the store; a lane that has
/// never synced serves its labeled static fallback.
pub(crate) fn fetch_catalog(state: &AppState) -> Vec<ModelDef> {
    catalog_snapshot(state)
}

/// Fetch Zen's own models listing provider-direct: Bun
/// fingerprint client + opencode identity headers, URL
/// derived from the registry listing `base_url`. Free-only
/// filtering happens in `parse_zen_listing` from listing
/// metadata; models.dev is not consulted.
pub(crate) async fn fetch_zen_models(state: &AppState) -> Result<Vec<ModelDef>, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(25),
        fetch_zen_models_inner(state),
    )
    .await
    .map_err(|_| "zen models listing timed out".to_string())?
}

pub(crate) async fn fetch_zen_models_inner(state: &AppState) -> Result<Vec<ModelDef>, String> {
    let client = router_providers::fingerprint::bun_client()
        .map_err(|error| format!("zen fingerprint client: {error}"))?;
    let headers = {
        let mut store = state.store.lock().await;
        store.opencode_headers(None, true, now_ms())
    };
    let url = router_providers::models_sync::models_url("opencode")
        .ok_or_else(|| "zen models url unknown".to_string())?;
    let response = client
        .get(url)
        .timeout(std::time::Duration::from_secs(15))
        .headers(to_header_map(&headers))
        .send()
        .await
        .map_err(|error| format!("zen models listing fetch: {error}"))?;
    let status = i64::from(response.status().as_u16());
    let body = response
        .text()
        .await
        .map_err(|error| format!("zen models listing body: {error}"))?;
    tokio::task::spawn_blocking(move || {
        router_providers::models_sync::parse_zen_listing(status, &body)
    })
    .await
    .map_err(|_| "zen models listing parse task failed".to_string())?
}

/// Fetch Kilo's own models listing provider-direct: plain
/// client, catalog headers carry the configured Kilo key
/// when set (never logged), URL derived from the registry
/// `base_url`. Free-only filtering in `parse_kilo_listing`.
pub(crate) async fn fetch_kilo_models(state: &AppState) -> Result<Vec<ModelDef>, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        fetch_kilo_models_inner(state),
    )
    .await
    .map_err(|_| "kilo models listing timed out".to_string())?
}

pub(crate) async fn fetch_kilo_models_inner(state: &AppState) -> Result<Vec<ModelDef>, String> {
    let client = wreq::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| format!("kilo client: {error}"))?;
    let url = router_providers::models_sync::models_url("kilocode")
        .ok_or_else(|| "kilo models url unknown".to_string())?;
    let response = client
        .get(url)
        .timeout(std::time::Duration::from_secs(15))
        .headers(to_header_map(&state.kilo_config.catalog_headers()))
        .send()
        .await
        .map_err(|error| format!("kilo models listing fetch: {error}"))?;
    let status = i64::from(response.status().as_u16());
    let body = response
        .text()
        .await
        .map_err(|error| format!("kilo models listing body: {error}"))?;
    let extra = state.kilo_config.extra_ids.clone();
    tokio::task::spawn_blocking(move || {
        router_providers::models_sync::parse_kilo_listing(status, &body, &extra)
    })
    .await
    .map_err(|_| "kilo models listing parse task failed".to_string())?
}

pub(crate) fn to_header_map(headers: &BTreeMap<String, String>) -> wreq::header::HeaderMap {
    let mut map = wreq::header::HeaderMap::new();
    for (key, value) in headers {
        if let (Ok(name), Ok(value)) = (
            wreq::header::HeaderName::from_bytes(key.as_bytes()),
            wreq::header::HeaderValue::from_str(value),
        ) {
            map.insert(name, value);
        }
    }
    map
}

/// Custom models in a catalog snapshot (source = a node
/// prefix; lane sources are `zen`/`kilo`).
fn custom_catalog_models<'a>(state: &AppState, catalog: &'a [ModelDef]) -> Vec<&'a ModelDef> {
    let prefixes: Vec<String> = crate::routes::custom::custom_nodes(state)
        .into_iter()
        .map(|(node, _)| node.prefix)
        .collect();
    catalog
        .iter()
        .filter(|model| prefixes.contains(&model.source))
        .collect()
}

/// Disabled check for a custom model: bucket keyed by prefix,
/// entries prefixed (inventory toggle) or bare.
fn custom_disabled(raw: &serde_json::Map<String, Value>, model: &ModelDef) -> bool {
    let buckets = raw.get("disabledModels").and_then(Value::as_object);
    let Some(buckets) = buckets else { return false };
    let mut keys = vec![model.source.as_str()];
    keys.extend(model.aliases.iter().filter_map(|a| a.split('/').next()));
    let ids: Vec<&Value> = keys
        .iter()
        .filter_map(|k| buckets.get(*k).and_then(Value::as_array))
        .flatten()
        .collect();
    if ids.is_empty() {
        return false;
    }
    let bare = model
        .id
        .strip_prefix(&format!("{}/", model.source))
        .unwrap_or(&model.id);
    ids.iter().filter_map(|v| v.as_str()).any(|id| {
        let id = id.trim();
        id == model.id || id == bare || model.aliases.iter().any(|a| a == id)
    })
}

/// Append one inventory group per custom node (provider =
/// prefix, the disabledModels storage alias; id = node id,
/// the sync-settings key). Models come from the snapshot,
/// so disabled/never-synced nodes list an empty group; the
/// handler's sync overlay then attaches state by group id.
fn append_custom_inventory(
    state: &AppState,
    catalog: &[ModelDef],
    raw: &serde_json::Map<String, Value>,
    view: &mut Value,
) {
    let Some(providers) = view.get_mut("providers").and_then(Value::as_array_mut) else {
        return;
    };
    for (node, enabled) in crate::routes::custom::custom_nodes(state) {
        let mut entries: BTreeMap<String, Value> = BTreeMap::new();
        for model in catalog.iter().filter(|m| m.source == node.prefix) {
            let resolved =
                crate::dashboard::models::resolve_caps(model, raw, &synced_snapshot(state));
            let mut entry = json!({
                "id": model.id,
                "custom": true,
                "disabled": custom_disabled(raw, model),
                "contextWindow": resolved.context,
                "maxOutput": resolved.output,
                "vision": resolved.vision(),
                "reasoning": resolved.reasoning(),
                "tools": resolved.tools(),
                "thinkingLevels": resolved.efforts,
                "free": resolved.free(),
            });
            if !model.name.is_empty() {
                entry["name"] = json!(model.name);
            }
            entries.insert(model.id.clone(), entry);
        }
        providers.push(json!({
            "provider": node.prefix,
            "id": node.id,
            "label": node.name,
            "connected": true,
            "active": enabled,
            "models": entries.into_values().collect::<Vec<_>>(),
        }));
    }
}

/// Fetch every active connection's own `/models` listing
/// (keyless = no auth header), SSRF static + DNS recheck
/// gate the dial, plain client (never the Zen identity),
/// redirects refused. No free filter here (the sync mode
/// decides): every listed model is cached bare with
/// `source = prefix` and the listing's own paid flag
/// (`:free` / zero-pricing rows are not paid).
pub(crate) async fn fetch_custom_models_all(
    state: &AppState,
    node_id: &str,
) -> Vec<(String, Result<Vec<ModelDef>, String>)> {
    // Every active connection syncs its own listing
    // (entitlements differ per account/key); caller
    // unions with per-connection last-good.
    let resolved = {
        let Ok(guard) = state.providers.lock() else {
            return vec![(
                node_id.to_string(),
                Err("providers store unavailable".into()),
            )];
        };
        let Some(store) = guard.as_ref() else {
            return vec![(
                node_id.to_string(),
                Err("providers store unavailable".into()),
            )];
        };
        let node = match store.node(node_id) {
            Ok(Some(node)) => node,
            Ok(None) => {
                return vec![(
                    node_id.to_string(),
                    Err(format!("unknown custom provider: {node_id}")),
                )];
            }
            Err(error) => return vec![(node_id.to_string(), Err(op_error_message(&error)))],
        };
        let conns: Vec<_> = match store.connections() {
            Ok(conns) => conns
                .into_iter()
                .filter(|c| c.node_id == node.id && c.is_active)
                .collect(),
            Err(error) => return vec![(node_id.to_string(), Err(op_error_message(&error)))],
        };
        if conns.is_empty() {
            return vec![(
                node_id.to_string(),
                Err(format!("{}: no active connection", node.prefix)),
            )];
        }
        let mut out = Vec::new();
        for conn in conns {
            match store.connection_key(&conn.id) {
                Ok(key) => out.push((node.clone(), conn, Ok(key))),
                Err(error) => out.push((node.clone(), conn, Err(op_error_message(&error)))),
            }
        }
        out
    };
    let mut results = Vec::new();
    for (node, conn, key) in resolved {
        let id = conn.id.clone();
        let result = match key {
            Ok(key) => tokio::time::timeout(
                std::time::Duration::from_secs(20),
                fetch_custom_connection_models(state, &node, &conn, key),
            )
            .await
            .map_err(|_| "custom models listing timed out".to_string())
            .and_then(|r| r),
            Err(error) => Err(error),
        };
        results.push((id, result));
    }
    results
}

/// Pre-dial guard + listing client; errors name the
/// failure only (never the operator-private base URL).
async fn listing_client(
    base_url: &str,
    allow_private: bool,
    auth_on: bool,
) -> Result<wreq::Client, String> {
    crate::providers::check_base_url(base_url, allow_private, auth_on)?;
    crate::providers::check_base_url_dns(base_url, allow_private, auth_on).await?;
    wreq::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .build()
        .map_err(|_| "models client build failed".to_string())
}

async fn fetch_custom_connection_models(
    state: &AppState,
    node: &crate::providers::Node,
    conn: &crate::providers::Connection,
    key: Option<String>,
) -> Result<Vec<ModelDef>, String> {
    let node = node.clone();
    let conn = conn.clone();
    let allow_private = conn.allow_private_networking;
    // Cloudflare: the locked template + this
    // connection's account id; everyone else the node
    // base as stored.
    let base_url = crate::providers::builtin::effective_base_url(&node, &conn)?;
    let auth_on =
        crate::auth_snapshot(state).is_ok_and(crate::auth::Snapshot::gate_requires_session);
    // Pre-dial failures keep the seeded catalogue for
    // static-catalogue builtins (OVHcloud/GLM), same as a
    // listing that never answers: a device DNS/guard
    // failure otherwise syncs zero models while the
    // seeded list is right there (OVH device 2027-01-02).
    let client = match listing_client(&base_url, allow_private, auth_on).await {
        Ok(client) => client,
        Err(error) => {
            if let Some(models) = static_fallback_models(&node) {
                return Ok(models);
            }
            return Err(error);
        }
    };
    // Cloudflare Workers AI: official models/search
    // listing (OpenAI-compat /v1/models answers 405),
    // bounded pagination; parser flags
    // allowlist rows free, others paid (free/all toggle).
    if node.prefix == "cf" && crate::providers::builtin::row_for_node(&node).is_some() {
        return fetch_cloudflare_models(&client, &base_url, key.as_deref()).await;
    }
    let url = router_providers::endpoint(&base_url, "models");
    let mut request = client.get(&url).timeout(std::time::Duration::from_secs(15));
    if node.node_type == "anthropic-compatible" {
        request = request.header("anthropic-version", "2023-06-01");
        if let Some(key) = &key {
            request = request.header("x-api-key", key);
        }
    } else if let Some(key) = &key {
        request = request.header("authorization", format!("Bearer {key}"));
    }
    // Error strings name the prefix only: a wreq error would
    // embed the base URL, which is operator-private.
    let Ok(response) = request.send().await else {
        // GLM static fallback covers a listing that
        // never answers, not just a bad body.
        if let Some(models) = static_fallback_models(&node) {
            return Ok(models);
        }
        return Err(format!("{} models listing fetch failed", node.prefix));
    };
    let mut status = i64::from(response.status().as_u16());
    let mut body = response
        .text()
        .await
        .map_err(|_| format!("{} models listing body failed", node.prefix))?;
    // OVHcloud optional key: the listing is public
    // (anonymous 200 live-verified) while a rejected /
    // still-propagating key 403s it. Sync must not show
    // zero models for a bad key — retry the listing
    // anonymous; validate/chat still judge the key.
    if ovh_anonymous_listing_retry(&node, key.is_some(), status)
        && let Ok(retry) = client
            .get(&url)
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
    {
        let retry_status = i64::from(retry.status().as_u16());
        if (200..=299).contains(&retry_status)
            && let Ok(retry_body) = retry.text().await
        {
            tracing::warn!(
                prefix = %node.prefix,
                status,
                "keyed models listing rejected; anonymous listing synced"
            );
            status = retry_status;
            body = retry_body;
        }
    }
    let prefix = node.prefix.clone();
    let parsed = tokio::task::spawn_blocking(move || {
        router_providers::models_sync::parse_generic_listing(status, &body, &prefix)
    })
    .await
    .map_err(|_| format!("{} models listing parse task failed", node.prefix))?;
    let parsed = ovh_keyed_merge(&client, &node, &url, key.is_some(), status, parsed).await;
    let mut models = glm_intersect(&node, parsed)?;
    // Built-in id normalization (Google lists
    // `models/gemini-…`, chat takes the bare id), then
    // dedupe on the normalized spelling.
    for model in &mut models {
        model.id = crate::providers::builtin::normalize_model_id(&node.prefix, &model.id);
        if model.name.starts_with("models/") {
            model.name.clone_from(&model.id);
        }
    }
    merge_gemini_details(&client, &node, key.as_deref(), &mut models).await;
    let mut seen = std::collections::BTreeSet::new();
    models.retain(|model| seen.insert(model.id.clone()));
    let builtin_row = crate::providers::builtin::row_for_node(&node);
    for model in &mut models {
        // Id normalization can expose a `:free` suffix the
        // raw listing id hid; never mark those paid, and
        // the keyless-local lane is never paid (colon ids
        // stay byte-exact). Other rows keep the parser's
        // listing-evidence flag.
        model.paid =
            crate::providers::builtin::synced_model_paid(builtin_row, &model.id, model.paid);
        if node.node_type == "custom-embedding" {
            model.kind = "embedding".to_string();
        }
    }
    Ok(models)
}

/// `OVHcloud` keyed catalogue merge leg: with a key, the
/// keyed listing may carry models the anonymous (free)
/// listing does not. Fetch anonymous and merge —
/// anonymous rows free, keyed-only extras paid — so
/// sync-all keeps the union and free-only filters the
/// extras. Any anonymous-leg failure keeps the keyed
/// list (seeded ids still judge free downstream).
async fn ovh_keyed_merge(
    client: &wreq::Client,
    node: &crate::providers::Node,
    url: &str,
    has_key: bool,
    status: i64,
    parsed: Result<Vec<ModelDef>, String>,
) -> Result<Vec<ModelDef>, String> {
    if !has_key
        || !(200..=299).contains(&status)
        || !crate::providers::builtin::row_for_node(node).is_some_and(|row| row.optional_api_key)
    {
        return parsed;
    }
    let Ok(keyed) = parsed else { return parsed };
    let Ok(anon) = client
        .get(url)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
    else {
        return Ok(keyed);
    };
    if !anon.status().is_success() {
        return Ok(keyed);
    }
    let anon_status = i64::from(anon.status().as_u16());
    let Ok(anon_body) = anon.text().await else {
        return Ok(keyed);
    };
    let prefix = node.prefix.clone();
    let anonymous = tokio::task::spawn_blocking(move || {
        router_providers::models_sync::parse_generic_listing(anon_status, &anon_body, &prefix)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();
    Ok(merge_ovh_keyed_free(keyed, anonymous))
}

/// Gemini details: the OpenAI-compat listing carries
/// ids only; native `/v1beta/models` carries token
/// limits + display names. Best-effort merge, compat
/// list wins on failure.
async fn merge_gemini_details(
    client: &wreq::Client,
    node: &crate::providers::Node,
    key: Option<&str>,
    models: &mut [ModelDef],
) {
    if node.prefix != "gemini" || !node.base_url.contains("generativelanguage.googleapis.com") {
        return;
    }
    let Some(key) = key else { return };
    let native_url = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000";
    if let Ok(response) = client
        .get(native_url)
        .header("x-goog-api-key", key)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        && response.status().is_success()
        && let Ok(native_body) = response.text().await
    {
        router_providers::models_sync::merge_gemini_native_details(models, &native_body);
    }
}

/// Merge OVH keyed + anonymous listings: anonymous
/// rows free (win on duplicate id), keyed-only extras
/// paid. Order: anonymous first, then keyed extras.
fn merge_ovh_keyed_free(keyed: Vec<ModelDef>, anonymous: Vec<ModelDef>) -> Vec<ModelDef> {
    let free_ids: std::collections::BTreeSet<String> =
        anonymous.iter().map(|model| model.id.clone()).collect();
    let mut merged: Vec<ModelDef> = anonymous
        .into_iter()
        .map(|mut model| {
            model.paid = false;
            model
        })
        .collect();
    for mut model in keyed {
        if !free_ids.contains(&model.id) {
            model.paid = true;
            merged.push(model);
        }
    }
    merged
}

/// Whether a rejected keyed listing retries anonymous:
/// only the optional-key lane (`OVHcloud`), only with a
/// key actually sent, only on an auth rejection.
fn ovh_anonymous_listing_retry(node: &crate::providers::Node, has_key: bool, status: i64) -> bool {
    has_key
        && matches!(status, 401 | 403)
        && crate::providers::builtin::row_for_node(node).is_some_and(|row| row.optional_api_key)
}

/// Static fallback rows for a built-in node with a
/// static set (GLM plan models), else `None`.
fn static_fallback_models(node: &crate::providers::Node) -> Option<Vec<ModelDef>> {
    crate::providers::builtin::row_for_node(node)
        .filter(crate::providers::builtin::Builtin::has_static_models)
        .map(crate::providers::builtin::static_model_defs)
}

/// GLM Coding Plan: only the three plan-callable
/// models may publish. A listing that answers is
/// intersected with the static set (plan caps win); a
/// listing that fails, or intersects empty, falls
/// back to the static set instead of erroring sync.
/// Other nodes pass the parse result through.
fn glm_intersect(
    node: &crate::providers::Node,
    parsed: Result<Vec<ModelDef>, String>,
) -> Result<Vec<ModelDef>, String> {
    // OVHcloud: live listing shaped by the seeded
    // catalogue (non-chat filtered, seeded caps, live
    // context wins); a failed/empty listing keeps the
    // seeded 17 instead of erroring sync.
    if let Some(row) =
        crate::providers::builtin::row_for_node(node).filter(|row| row.optional_api_key)
    {
        return Ok(match parsed {
            Ok(models) => {
                let shaped = crate::providers::builtin::ovh_live_models(models);
                if shaped.is_empty() {
                    crate::providers::builtin::static_model_defs(row)
                } else {
                    shaped
                }
            }
            Err(_) => crate::providers::builtin::static_model_defs(row),
        });
    }
    let Some(row) =
        crate::providers::builtin::row_for_node(node).filter(|row| !row.static_models.is_empty())
    else {
        return parsed;
    };
    let Ok(mut models) = parsed else {
        return Ok(crate::providers::builtin::static_model_defs(row));
    };
    models.retain(|model| {
        row.static_models
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&model.id))
    });
    if models.is_empty() {
        return Ok(crate::providers::builtin::static_model_defs(row));
    }
    for model in &mut models {
        if let Some(static_row) = crate::providers::builtin::static_model_defs(row)
            .into_iter()
            .find(|candidate| candidate.id.eq_ignore_ascii_case(&model.id))
        {
            model.id = static_row.id;
            model.reasoning = true;
            model.paid = true;
            model.context_window = static_row.context_window;
            model.input = static_row.input;
        }
    }
    Ok(models)
}

/// Cloudflare Workers AI model sync: the official
/// `GET …/ai/models/search` listing, task-filtered,
/// at most 5 pages of 100 (bounded even if the
/// listing claims more), intersected with the
/// curated free-allocation allowlist by the parser.
/// Error strings name the prefix only — the URL
/// carries the account id.
async fn fetch_cloudflare_models(
    client: &wreq::Client,
    base_url: &str,
    key: Option<&str>,
) -> Result<Vec<ModelDef>, String> {
    const MAX_PAGES: i64 = 5;
    let ai_base = base_url.strip_suffix("/v1").unwrap_or(base_url);
    let mut models: Vec<ModelDef> = Vec::new();
    let mut page = 1i64;
    loop {
        let url =
            format!("{ai_base}/models/search?task=Text%20Generation&per_page=100&page={page}");
        let mut request = client.get(&url).timeout(std::time::Duration::from_secs(15));
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        let response = request
            .send()
            .await
            .map_err(|_| "cf models listing fetch failed".to_string())?;
        let status = i64::from(response.status().as_u16());
        let body = response
            .text()
            .await
            .map_err(|_| "cf models listing body failed".to_string())?;
        let (page_models, total_pages) = tokio::task::spawn_blocking(move || {
            router_providers::models_sync::parse_cloudflare_search(status, &body)
        })
        .await
        .map_err(|_| "cf models listing parse task failed".to_string())??;
        for model in page_models {
            if !models.iter().any(|seen| seen.id == model.id) {
                models.push(model);
            }
        }
        let last = total_pages.map_or(page, |total| total.min(MAX_PAGES));
        if page >= last {
            break;
        }
        page += 1;
    }
    if models.is_empty() {
        return Err("cf models listing has no text-generation models".to_string());
    }
    Ok(models)
}

/// Named message out of a providers `OpError` body (never
/// key material: store errors carry status/shape only).
fn op_error_message(error: &crate::providers::OpError) -> String {
    error
        .body
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .unwrap_or("providers store error")
        .to_string()
}

#[cfg(test)]
mod ovh_sync_tests {
    use super::{merge_ovh_keyed_free, ovh_anonymous_listing_retry};

    fn node(id: &str, prefix: &str) -> crate::providers::Node {
        crate::providers::Node {
            id: id.to_string(),
            node_type: "openai-compatible".to_string(),
            name: prefix.to_string(),
            prefix: prefix.to_string(),
            api_type: "chat".to_string(),
            base_url: crate::providers::builtin::OVH_BASE_URL.to_string(),
            url_suffix: prefix.to_string(),
            url_suffix_generated: false,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn ovh_merge_keyed_paid_free_anonymous() {
        let def = |id: &str| crate::ModelDef {
            id: id.to_string(),
            ..Default::default()
        };
        let merged = merge_ovh_keyed_free(
            vec![def("free-a"), def("keyed-only")],
            vec![def("free-a"), def("free-b")],
        );
        let rows: Vec<(&str, bool)> = merged
            .iter()
            .map(|model| (model.id.as_str(), model.paid))
            .collect();
        assert_eq!(
            rows,
            vec![("free-a", false), ("free-b", false), ("keyed-only", true)]
        );
    }

    #[test]
    fn ovh_keyed_listing_rejection_retries_anonymous() {
        let ovh = node("openai-compatible-chat-ovh", "ovh");
        // Fresh-key 403 (device): public listing retries
        // anonymous so sync never shows zero models.
        assert!(ovh_anonymous_listing_retry(&ovh, true, 403));
        assert!(ovh_anonymous_listing_retry(&ovh, true, 401));
        // Anonymous already, success, or server error: no.
        assert!(!ovh_anonymous_listing_retry(&ovh, false, 403));
        assert!(!ovh_anonymous_listing_retry(&ovh, true, 200));
        assert!(!ovh_anonymous_listing_retry(&ovh, true, 500));
        // Other lanes keep their auth verdict.
        let other = node("openai-compatible-chat-openai", "openai");
        assert!(!ovh_anonymous_listing_retry(&other, true, 403));
    }
}
