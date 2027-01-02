//! Provider/catalog/pricing/settings dashboard reads.

use crate::{
    AppState, HttpResponse, Json, ModelDef, Response, State, Uri, Value, auth, auth_snapshot,
    dashboard, fresh_raw, json, now_ms, reply_response, stored_snapshot,
};

pub(crate) async fn providers(State(state): State) -> Json<Value> {
    // Stored config summary; the Kilo API key itself never leaves
    // the process, only whether one is set.
    let mut config = serde_json::to_value(stored_snapshot(&state)).unwrap_or_else(|_| json!({}));
    if let Some(object) = config.as_object_mut() {
        object.remove("kiloApiKey");
        // Local upstream entries carry their own keys; strip
        // them too, keeping the route/shape otherwise.
        if let Some(upstreams) = object
            .get_mut("localUpstreams")
            .and_then(Value::as_array_mut)
        {
            for upstream in upstreams.iter_mut().filter_map(Value::as_object_mut) {
                upstream.remove("apiKey");
            }
        }
        object.insert(
            "kiloApiKeySet".to_string(),
            json!(!stored_snapshot(&state).kilo_api_key.is_empty()),
        );
        object.insert("invalid".to_string(), json!(state.config_invalid));
        object.insert(
            "file".to_string(),
            json!(state.config_file.display().to_string()),
        );
    }
    Json(json!({
        "providers": router_providers::descriptors(),
        "config": config,
    }))
}

// ---------- dashboard reads (dashboard module) ----------

/// Availability snapshot (U2 provider-direct sync): each
/// enabled lane serves its last good synced list (free-only,
/// from the provider's own `/models`); a never-synced lane
/// serves the written free-only fallback labeled `static`
/// in `catalogState`/doctor; a disabled lane serves
/// nothing. Custom nodes (C2a) merge the same way, except
/// never-synced serves nothing (no static fallback) and the
/// cached bare upstream ids publish as `{prefix}/{bare}`
/// with `source = prefix`. No network on the read path —
/// the background loop and manual sync refresh the store.
pub(crate) fn catalog_snapshot(state: &AppState) -> Vec<ModelDef> {
    let raw = fresh_raw(state);
    let settings = crate::sync::models::SyncSettings::from_raw(&raw);
    let now = now_ms();
    let nodes = crate::routes::custom::custom_nodes(state);
    let mut models = Vec::new();
    if let Ok(store) = state.model_sync.lock() {
        for lane in router_providers::models_sync::LANES {
            let enabled = crate::dashboard::stub::connection_flags(&raw, lane).0;
            let (lane_models, _source) =
                store
                    .lane(lane)
                    .availability(lane, enabled, now, settings.interval_ms);
            models.extend(lane_models);
        }
        for (node, enabled) in &nodes {
            let lane = store.lane(&node.id);
            let (mut node_models, _source) =
                lane.availability(&node.id, *enabled, now, settings.interval_ms);
            // GLM Coding Plan static fallback: the three
            // plan-callable models publish as soon as a
            // connection is active, before first sync;
            // a synced list replaces them wholesale.
            if *enabled
                && lane.synced_at_ms.is_none()
                && node_models.is_empty()
                && let Some(row) = crate::providers::builtin::row_for_node(node)
                && row.has_static_models()
            {
                node_models = crate::providers::builtin::static_model_defs(row);
            }
            // availability() already yields nothing when
            // disabled or never-synced (no static fallback
            // for a node id); stale keeps the last good list.
            models.extend(node_models.into_iter().map(|mut model| {
                // Node-id spelling (`{node-id}/{bare}`, as
                // combo picker/dashboard store it) routes
                // as an exact alias of canonical
                // `{prefix}/{bare}` — prefix may differ
                // from the node-id suffix.
                model.aliases = vec![format!("{}/{}", node.id, model.id)];
                model.id = format!("{}/{}", node.prefix, model.id);
                model.source.clone_from(&node.prefix);
                if node.node_type == "custom-embedding" {
                    model.kind = "embedding".to_string();
                }
                model
            }));
        }
        // Kiro (O2): default-off — models publish only with
        // an active connection; synced list wins, static
        // free-plan fallback before first sync, kr/{bare}.
        // Antigravity (O3): default-off like Kiro; agy/{bare}.
        if crate::antigravity::has_active(state) {
            let synced = store.lane(crate::antigravity::PROVIDER_ID);
            let lane_models = if synced.synced_at_ms.is_some() && !synced.models.is_empty() {
                synced.models
            } else {
                crate::antigravity::static_free_models()
            };
            models.extend(lane_models.into_iter().map(|mut model| {
                // Canonical agy/ prefix; synced rows may
                // still carry legacy ag/ (or bare) ids.
                let bare = ["agy/", "ag/", "antigravity-cli/", "antigravity/"]
                    .iter()
                    .find_map(|prefix| model.id.strip_prefix(prefix))
                    .unwrap_or(&model.id)
                    .to_string();
                model.id = format!("agy/{bare}");
                model.source = crate::antigravity::PROVIDER_ID.into();
                model
            }));
        }
        if crate::kiro::has_active(state) {
            let synced = store.lane("kiro");
            let lane_models = if synced.synced_at_ms.is_some() && !synced.models.is_empty() {
                synced.models
            } else {
                crate::kiro::static_free_models()
            };
            models.extend(lane_models.into_iter().map(|mut model| {
                if !model.id.starts_with("kr/") {
                    model.id = format!("kr/{}", model.id);
                }
                model.source = "kiro".into();
                model
            }));
        }
        // MiniMax Code CN/Global: default-off like Kiro;
        // synced list wins, static list before first sync,
        // mmc/{bare} / mmg/{bare}. Without this the sync
        // cache was written but never published, so Sync
        // Models changed nothing anywhere.
        for provider in crate::checkin::MINIMAX_PROVIDERS {
            if crate::checkin::active_accounts(state, &[provider]).is_empty() {
                continue;
            }
            let synced = store.lane(provider);
            let lane_models = if synced.synced_at_ms.is_some() && !synced.models.is_empty() {
                synced.models
            } else {
                crate::checkin::minimax_models(provider)
            };
            let alias = if provider == "minimax-code" {
                "mmc"
            } else {
                "mmg"
            };
            models.extend(lane_models.into_iter().map(|mut model| {
                let bare = model
                    .id
                    .strip_prefix(&format!("{alias}/"))
                    .unwrap_or(&model.id)
                    .to_string();
                model.id = format!("{alias}/{bare}");
                model.source = provider.into();
                model
            }));
        }
        publish_qoder_synced(state, &store, &mut models);
        publish_buddy_synced(state, &store, &mut models);
    }
    models
}

/// Qoder sites publish their synced `COSY` catalogue only
/// (no static server list),
/// `qd/`/`qdcn/`/`qdteam/` prefixes. Without this the sync
/// cache was never published and Sync Models changed
/// nothing anywhere.
fn publish_qoder_synced(
    state: &AppState,
    store: &crate::sync::models::Store,
    models: &mut Vec<ModelDef>,
) {
    for provider in crate::qoder::PROVIDERS {
        if !crate::qoder::has_active(state, provider) {
            continue;
        }
        let synced = store.lane(provider);
        if synced.synced_at_ms.is_none() {
            continue;
        }
        let alias = crate::qoder::prefix(provider);
        models.extend(synced.models.into_iter().map(|mut model| {
            let bare = model
                .id
                .strip_prefix(&format!("{alias}/"))
                .unwrap_or(&model.id)
                .to_string();
            model.id = format!("{alias}/{bare}");
            model.source = provider.into();
            model
        }));
    }
}

/// Buddy lanes publish `wb/`/`cbcn/`/`cbai/`: synced list
/// wins; `CodeBuddy`'s static registry list publishes
/// before first sync, `WorkBuddy` only its synced
/// per-account `/v3/config` roster (no static list).
fn publish_buddy_synced(
    state: &AppState,
    store: &crate::sync::models::Store,
    models: &mut Vec<ModelDef>,
) {
    for provider in crate::buddy::PROVIDERS {
        if !crate::buddy::has_active(state, provider) {
            continue;
        }
        let synced = store.lane(provider);
        let lane_models = if synced.synced_at_ms.is_some() && !synced.models.is_empty() {
            synced.models
        } else {
            crate::buddy::static_models(provider)
        };
        let alias = crate::buddy::prefix(provider);
        models.extend(lane_models.into_iter().map(|mut model| {
            let bare = model
                .id
                .strip_prefix(&format!("{alias}/"))
                .unwrap_or(&model.id)
                .to_string();
            model.id = format!("{alias}/{bare}");
            model.source = provider.into();
            model
        }));
    }
}

/// Per-lane sync view + settings for `catalogState` and the
/// models inventory overlay.
pub(crate) fn model_sync_view(state: &AppState) -> Value {
    let raw = fresh_raw(state);
    let settings = crate::sync::models::SyncSettings::from_raw(&raw);
    let now = now_ms();
    let syncing: Vec<String> = state
        .syncing_lanes
        .lock()
        .map_or_else(|_| Vec::new(), |guard| guard.iter().cloned().collect());
    let mut providers = serde_json::Map::new();
    let mut last_sync: Option<i64> = None;
    let mut errors: Vec<String> = Vec::new();
    let nodes = crate::routes::custom::custom_nodes(state);
    if let Ok(store) = state.model_sync.lock() {
        for lane in router_providers::models_sync::LANES {
            let enabled = crate::dashboard::stub::connection_flags(&raw, lane).0;
            let lane_state = store.lane(lane);
            if let Some(at) = lane_state.synced_at_ms {
                last_sync = Some(last_sync.map_or(at, |prev: i64| prev.max(at)));
            }
            if !lane_state.error.is_empty() {
                errors.push(format!("{lane}: {}", lane_state.error));
            }
            providers.insert(
                lane.to_string(),
                crate::sync::models::lane_view(&lane_state, lane, enabled, &settings, now),
            );
        }
        // OAuth lanes (Kiro/Antigravity/MiniMax Code/Qoder): same
        // lane view so sync mode/time/count are visible,
        // not silent.
        for lane in [
            "kiro",
            crate::antigravity::PROVIDER_ID,
            "minimax-code",
            "minimax-code-global",
            "qoder",
            "qoder-cn",
            "qoder-team",
            "workbuddy",
            "codebuddy-cn",
            "codebuddy-intl",
        ] {
            let enabled = match lane {
                "kiro" => crate::kiro::has_active(state),
                "minimax-code" | "minimax-code-global" => {
                    !crate::checkin::active_accounts(state, &[lane]).is_empty()
                }
                "qoder" | "qoder-cn" | "qoder-team" => crate::qoder::has_active(state, lane),
                "workbuddy" | "codebuddy-cn" | "codebuddy-intl" => {
                    crate::buddy::has_active(state, lane)
                }
                _ => crate::antigravity::has_active(state),
            };
            let lane_state = store.lane(lane);
            if let Some(at) = lane_state.synced_at_ms {
                last_sync = Some(last_sync.map_or(at, |prev: i64| prev.max(at)));
            }
            if !lane_state.error.is_empty() {
                errors.push(format!("{lane}: {}", lane_state.error));
            }
            providers.insert(
                lane.to_string(),
                crate::sync::models::lane_view(&lane_state, lane, enabled, &settings, now),
            );
        }
        // Custom nodes key by node id (cache/settings key).
        for (node, enabled) in &nodes {
            let node_state = store.lane(&node.id);
            if let Some(at) = node_state.synced_at_ms {
                last_sync = Some(last_sync.map_or(at, |prev: i64| prev.max(at)));
            }
            if !node_state.error.is_empty() {
                errors.push(format!("{}: {}", node.prefix, node_state.error));
            }
            providers.insert(
                node.id.clone(),
                crate::sync::models::lane_view(&node_state, &node.id, *enabled, &settings, now),
            );
        }
    }
    let mut view = json!({
        "running": !syncing.is_empty(),
        "syncing": syncing,
        "modelCount": catalog_snapshot(state).len(),
        "autoSync": settings.auto,
        "intervalMinutes": settings.interval_minutes(),
        "providers": providers,
    });
    if let Some(at) = last_sync {
        view["lastSync"] = json!(crate::dashboard::api::format_rfc3339(at));
    }
    if !errors.is_empty() {
        view["lastError"] = json!(errors.join("; "));
    }
    view
}

/// 9router-go `healthH`: `HealthBody` + CORS headers (the
/// dashboard tunnel/Tailscale cards probe cross-origin).
/// Draining 503 is a named gap: stop is SIGTERM with a 2s
/// shutdown timeout, there is no drain mark to read yet.
pub(crate) async fn health() -> Response {
    let mut response = HttpResponse::Ok();
    for (name, value) in crate::health::CORS_HEADERS {
        response.insert_header((name, value));
    }
    response.json(crate::health::body())
}

/// 9router-go `WriteCORSPreflight`: 204 + CORS headers.
pub(crate) async fn health_preflight() -> Response {
    let mut response = HttpResponse::NoContent();
    for (name, value) in crate::health::CORS_HEADERS {
        response.insert_header((name, value));
    }
    response.finish()
}

// ---------- dashboard core /api reads (dashboard::api) ----------

/// Stored config re-read from disk for freshness (like
/// `dashboard_config`); the in-memory copy stands in when no
/// file exists yet.
pub(crate) fn fresh_stored(state: &AppState) -> router_core::config_store::StoredConfig {
    match std::fs::read(&state.config_file) {
        Ok(content) => {
            let mut stored = router_core::config_store::load_from_bytes(Some(&content)).0;
            if let Ok(vault) = state.vault.lock() {
                let _ =
                    router_core::config_store::apply_vault(&state.data_dir, &mut stored, &vault);
            }
            stored
        }
        Err(_) => stored_snapshot(state),
    }
}

/// The raw top-level config map (`StoredConfig.raw` bytes
/// parsed back); unparseable members drop.
pub(crate) fn raw_config_map(
    stored: &router_core::config_store::StoredConfig,
) -> serde_json::Map<String, Value> {
    stored
        .raw
        .as_ref()
        .map_or_else(serde_json::Map::new, |raw| {
            raw.iter()
                .filter_map(|(key, bytes)| {
                    serde_json::from_slice::<Value>(bytes)
                        .ok()
                        .map(|value| (key.clone(), value))
                })
                .collect()
        })
}

/// Parse the `userModelPricing` settings overlay (Go
/// `applyUserModelPricing` + `SetUserPricingOverrides`):
/// provider -> model -> {input, output, cached,
/// `cache_creation`} numeric rates. Malformed providers/models/
/// rows are dropped with a named warning and valid rows kept;
/// negative/non-finite rates drop the row (hardening over Go,
/// which accepts them).
pub(crate) fn pricing_overlay_from_raw(
    raw: &serde_json::Map<String, Value>,
) -> router_core::pricing::UserPricing {
    use router_core::pricing::ModelPricing;
    let Some(overlay) = raw.get("userModelPricing") else {
        return router_core::pricing::UserPricing::empty();
    };
    let Some(providers) = overlay.as_object() else {
        tracing::warn!("userModelPricing ignored: not an object");
        return router_core::pricing::UserPricing::empty();
    };
    let mut rows: Vec<(String, Vec<(String, ModelPricing)>)> = Vec::new();
    for (provider, models) in providers {
        let Some(models) = models.as_object() else {
            tracing::warn!(provider, "userModelPricing provider ignored: not an object");
            continue;
        };
        let mut row = Vec::new();
        for (model, fields) in models {
            let Some(fields) = fields.as_object() else {
                tracing::warn!(
                    provider,
                    model,
                    "userModelPricing row ignored: not an object"
                );
                continue;
            };
            let mut rates = ModelPricing::default();
            let mut any_set = false;
            let mut invalid = false;
            for (key, slot) in [
                ("input", &mut rates.input_per_1m),
                ("output", &mut rates.output_per_1m),
                ("cached", &mut rates.cached_per_1m),
                ("cache_creation", &mut rates.cache_creation_per_1m),
            ] {
                match fields.get(key) {
                    None => {}
                    Some(value) => match value.as_f64() {
                        Some(rate) if rate.is_finite() && rate >= 0.0 => {
                            *slot = rate;
                            any_set = true;
                        }
                        _ => {
                            tracing::warn!(
                                provider,
                                model,
                                key,
                                "userModelPricing rate ignored: not a non-negative number"
                            );
                            invalid = true;
                        }
                    },
                }
            }
            if invalid || !any_set || rates.is_zero() {
                if !invalid {
                    tracing::warn!(
                        provider,
                        model,
                        "userModelPricing row ignored: no usable rate"
                    );
                }
                continue;
            }
            row.push((model.clone(), rates));
        }
        if !row.is_empty() {
            rows.push((provider.clone(), row));
        }
    }
    router_core::pricing::UserPricing::from_rows(rows)
}

/// Clone of the live pricing overlay.
pub(crate) fn pricing_snapshot(state: &AppState) -> router_core::pricing::UserPricing {
    state.pricing.lock().map_or_else(
        |_| router_core::pricing::UserPricing::empty(),
        |g| g.clone(),
    )
}

/// Shared synced-catalog snapshot (`Arc` clone; the price
/// map itself is never copied per request).
pub(crate) fn synced_snapshot(
    state: &AppState,
) -> std::sync::Arc<router_core::pricing::SyncedPricing> {
    state.synced.lock().map_or_else(
        |_| router_core::pricing::SyncedPricing::empty_arc(),
        |g| g.pricing.clone(),
    )
}

/// Pricing seed for a served turn: canonical provider from
/// the lane source, served model id, live overlay + synced
/// snapshots. The same seed prices the Anthropic stamp and
/// the activity ledger, so both read one calculation.
pub(crate) fn pricing_seed(
    state: &AppState,
    source: &str,
    model: &str,
) -> router_core::pricing::PricingSeed {
    router_core::pricing::PricingSeed::new(
        source,
        model,
        pricing_snapshot(state),
        synced_snapshot(state),
    )
}

/// Catalog ids per lane for the synthetic connections: Zen
/// from the snapshot (seed before first refresh), Kilo once
/// its catalog has been fetched (empty until then).
pub(crate) fn lane_model_ids(state: &AppState) -> (Vec<String>, Vec<String>) {
    let catalog = catalog_snapshot(state);
    let ids = |source: &str| {
        catalog
            .iter()
            .filter(|model| model.source == source)
            .map(|model| model.id.clone())
            .collect()
    };
    (ids("zen"), ids("kilo"))
}

/// Settings view with the real auth overlay (1a-iii).
pub(crate) fn settings_view_now(state: &AppState) -> Value {
    let stored = fresh_stored(state);
    let snapshot = auth_snapshot(state).unwrap_or(auth::Snapshot {
        state: auth::SetupState::Undecided,
        fresh: false,
        has_password: false,
        password_changed: true,
        totp: crate::auth::TotpState::Disarmed,
    });
    let require_api_key = state.keys.lock().is_ok_and(|guard| {
        guard
            .as_ref()
            .is_some_and(|store| store.counts().is_ok_and(|(total, _)| total > 0))
    });
    let mut view = crate::dashboard::api::settings_view(
        &raw_config_map(&stored),
        &stored.plugins,
        &snapshot,
        require_api_key,
    );
    // Warp options parity (W2): normalized config, same
    // shape CLI `warp status --json` reports under options.
    if let Some(object) = view.as_object_mut() {
        object.insert(
            "warp".to_string(),
            serde_json::to_value(&stored.warp).unwrap_or(Value::Null),
        );
    }
    view
}

pub(crate) async fn api_settings(State(state): State) -> Json<Value> {
    Json(settings_view_now(&state))
}

pub(crate) async fn api_connections(State(state): State) -> Json<Value> {
    let (zen_ids, kilo_ids) = lane_model_ids(&state);
    let mut rows = crate::dashboard::api::connections_view_state(
        &fresh_raw(&state),
        &zen_ids,
        &kilo_ids,
        now_ms(),
    );
    if let Some(array) = rows.as_array_mut() {
        array.extend(crate::routes::custom::custom_connection_rows(&state));
        array.extend(crate::routes::oauth::oauth_connection_rows(&state));
    }
    Json(rows)
}

pub(crate) async fn api_providers_catalog() -> Json<Value> {
    Json(crate::dashboard::api::catalog_view())
}

pub(crate) async fn api_providers_client(State(state): State, uri: Uri) -> Json<Value> {
    let query = uri.query();
    let get = |key: &str| dashboard::query_get(query, key);
    let (provider, account_status, sort, page, page_size) = (
        get("provider"),
        get("accountStatus"),
        get("sort"),
        get("page"),
        get("pageSize"),
    );
    let (zen_ids, kilo_ids) = lane_model_ids(&state);
    Json(crate::dashboard::api::providers_client_view_extra(
        &fresh_raw(&state),
        &zen_ids,
        &kilo_ids,
        {
            let mut rows = crate::routes::oauth::oauth_connection_rows(&state);
            rows.extend(crate::routes::custom::custom_connection_rows(&state));
            rows
        },
        &crate::dashboard::api::ClientQuery {
            provider: &provider,
            account_status: &account_status,
            sort: &sort,
            page: &page,
            page_size: &page_size,
        },
        now_ms(),
    ))
}

/// Suggested free models for a catalog entry's fetcher. Only
/// the two advertised URL+type pairs fetch (exact-match
/// allowlist, see `crate::dashboard::api::suggested_target`); any
/// fetch/parse failure answers `200 {data: []}` like Go.
pub(crate) async fn api_suggested_models(uri: Uri) -> Response {
    let url = dashboard::query_get(uri.query(), "url");
    let filter_type = dashboard::query_get(uri.query(), "type");
    if url.is_empty() || filter_type.is_empty() {
        return reply_response(
            400,
            Some("application/json"),
            crate::dashboard::api::error_view("Missing url or type")
                .to_string()
                .into_bytes(),
        );
    }
    let Some(filter) = crate::dashboard::api::suggested_target(&url, &filter_type) else {
        // A known type on a foreign URL is still never
        // fetched; Go would fetch any public URL, this
        // router only its own two catalogs.
        let message = if matches!(filter_type.as_str(), "opencode-free" | "openrouter-free") {
            None
        } else {
            Some("Unknown filter type")
        };
        return match message {
            Some(message) => reply_response(
                400,
                Some("application/json"),
                crate::dashboard::api::error_view(message)
                    .to_string()
                    .into_bytes(),
            ),
            None => Json(json!({ "data": [] })).into_response(),
        };
    };
    let models = fetch_suggested_models(&url).await;
    let data = match filter {
        crate::dashboard::api::SuggestedFilter::OpencodeFree => {
            crate::dashboard::api::filter_opencode_free(&models)
        }
        crate::dashboard::api::SuggestedFilter::OpenRouterFree => {
            crate::dashboard::api::filter_openrouter_free(&models)
        }
    };
    Json(json!({ "data": data })).into_response()
}

pub(crate) async fn fetch_suggested_models(url: &str) -> Vec<Value> {
    // Plain client, same pattern as the Kilo catalog fetch.
    let Ok(client) = wreq::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
    else {
        return Vec::new();
    };
    let Ok(response) = client
        .get(url)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
    else {
        return Vec::new();
    };
    if response.status().as_u16() >= 400 {
        return Vec::new();
    }
    let Ok(body) = response.bytes().await else {
        return Vec::new();
    };
    if body.len() > 32 * 1024 * 1024 {
        return Vec::new();
    }
    serde_json::from_slice::<Value>(&body).map_or_else(
        |_| Vec::new(),
        |payload| crate::dashboard::api::suggested_models_from_payload(&payload),
    )
}

pub(crate) async fn api_combos(State(state): State) -> Json<Value> {
    let stored = fresh_stored(&state);
    Json(crate::dashboard::api::combos_view(
        &stored.combos,
        &raw_config_map(&stored),
    ))
}
