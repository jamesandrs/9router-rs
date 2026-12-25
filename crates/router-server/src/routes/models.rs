//! Model inventory reads, console reads, catalog fetch.

use crate::{
    AppState, BTreeMap, Json, ModelDef, Response, State, Uri, Value, catalog_snapshot, dashboard,
    fresh_stored, model_sync_view, now_ms, pricing_snapshot, raw_config_map, reply_response,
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
    (
        catalog_snapshot(state),
        stored.combos.clone(),
        raw_config_map(&stored),
    )
}

pub(crate) async fn api_models_inventory(State(state): State) -> Json<Value> {
    let (catalog, combos, raw) = models_inputs(&state);
    let mut view = crate::dashboard::models::inventory_view(&catalog, &combos, &raw);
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
    Json(crate::dashboard::models::routable_view(
        &catalog, &combos, &raw,
    ))
}

pub(crate) async fn api_models_list(State(state): State) -> Json<Value> {
    let (catalog, combos, raw) = models_inputs(&state);
    Json(crate::dashboard::models::models_list_view(
        &catalog,
        &combos,
        &raw,
        &pricing_snapshot(&state),
        &synced_snapshot(&state),
    ))
}

pub(crate) async fn api_models_meta(State(state): State) -> Json<Value> {
    let (catalog, _, raw) = models_inputs(&state);
    Json(crate::dashboard::models::meta_view(
        &catalog,
        &raw,
        &synced_snapshot(&state),
    ))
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
#[allow(clippy::unused_async)] // callers await; snapshot is sync
pub(crate) async fn fetch_catalog(state: &AppState) -> Vec<ModelDef> {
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
        store
            .opencode_headers(None, true, now_ms())
            .map_err(|error| format!("zen identity headers: {error}"))?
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
