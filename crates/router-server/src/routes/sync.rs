//! Provider-direct model sync wiring and version check.

use crate::{
    AppState, Json, ModelDef, Response, State, Uri, Value, dashboard, fetch_kilo_models,
    fetch_zen_models, fresh_raw, json, keys, model_sync_view, now_ms, persist_raw,
    run_write_no_state,
};

/// Supported models for dead-strip: only lanes with a
/// successful sync on record judge stored entries.
pub(crate) fn supported_models(state: &AppState) -> crate::sync::models::SupportedModels {
    let mut supported = crate::sync::models::SupportedModels::default();
    if let Ok(store) = state.model_sync.lock() {
        for lane in router_providers::models_sync::LANES {
            let lane_state = store.lane(lane);
            let ids = lane_state
                .synced_at_ms
                .map(|_| lane_state.models.iter().map(|m| m.id.clone()).collect());
            supported.lanes.insert(lane.to_string(), ids);
        }
    }
    supported
}

/// Strip/replace dead/unsupported models everywhere they are
/// stored (Jayden): disabled ids removed, combo members
/// replaced with the first supported same-lane model, dead
/// aliases/deprecations removed, key allowlists pruned (all-dead
/// replaced, never emptied into "all"). Runs on load and after
/// every successful provider sync; counts only in the log.
pub(crate) fn prune_dead_models(state: &AppState, reason: &str) {
    let supported = supported_models(state);
    if supported.lanes.values().all(Option::is_none) {
        return;
    }
    let mut raw = fresh_raw(state);
    let mut counts = crate::sync::models::prune_raw(&mut raw, &supported);
    if counts.raw_changed() && persist_raw(state, &raw).is_err() {
        tracing::warn!(reason, "dead-model prune persist failed");
        return;
    }
    let names = crate::sync::models::combo_names(&raw);
    let disabled = crate::sync::models::disabled_map(&raw);
    if let Ok(mut keys) = state.keys.lock()
        && let Some(store) = keys.as_mut()
    {
        match store.rewrite_allowlists(&keys::rfc3339_utc(now_ms()), |list| {
            crate::sync::models::prune_allowlist(list, &supported, &names, &disabled)
        }) {
            Ok(changed) => counts.allowlist_keys_changed = changed,
            Err(error) => {
                tracing::warn!(reason, %error, "dead-model allowlist prune failed");
            }
        }
    }
    if counts.raw_changed() || counts.allowlist_keys_changed > 0 {
        tracing::info!(
            reason,
            disabled_removed = counts.disabled_removed,
            combo_replaced = counts.combo_replaced,
            combo_removed = counts.combo_removed,
            alias_removed = counts.alias_removed,
            deprecation_removed = counts.deprecation_removed,
            allowlist_keys_changed = counts.allowlist_keys_changed,
            "dead/unsupported models stripped/replaced"
        );
    }
}

/// Sync one lane provider-direct (U2): fetch the provider's
/// own `/models` listing with lane-correct auth/fingerprint,
/// free-filter from listing metadata, replace the lane's
/// list wholesale and persist the cache. Failure keeps the
/// last good list (stale) with the named error. Single-flight
/// per lane: a concurrent sync of the same lane reports the
/// in-flight one instead of double-fetching.
pub(crate) async fn sync_lane(
    state: &std::sync::Arc<AppState>,
    lane: &str,
) -> Result<Vec<ModelDef>, String> {
    {
        let mut syncing = state
            .syncing_lanes
            .lock()
            .map_err(|_| "model sync state poisoned".to_string())?;
        if !syncing.insert(lane.to_string()) {
            return Err(format!("{lane} model sync already in flight"));
        }
    }
    let fetched = if lane == "opencode" {
        fetch_zen_models(state).await
    } else {
        fetch_kilo_models(state).await
    };
    let now = now_ms();
    let result = match fetched {
        Ok(models) => {
            if let Ok(mut store) = state.model_sync.lock()
                && let Some(entry) = store.providers.get_mut(lane)
            {
                entry.apply_success(models.clone(), now);
                if let Err(error) = store.save(&state.data_dir) {
                    tracing::warn!(%error, lane, "provider-models cache save failed");
                }
            }
            tracing::info!(lane, count = models.len(), "provider models synced");
            Ok(models)
        }
        Err(error) => {
            if let Ok(mut store) = state.model_sync.lock()
                && let Some(entry) = store.providers.get_mut(lane)
            {
                entry.apply_failure(error.clone(), now);
                if let Err(save_error) = store.save(&state.data_dir) {
                    tracing::warn!(%save_error, lane, "provider-models cache save failed");
                }
            }
            tracing::warn!(lane, %error, "provider models sync failed; last good kept");
            Err(error)
        }
    };
    if let Ok(mut syncing) = state.syncing_lanes.lock() {
        syncing.remove(lane);
    }
    result
}

/// Manual sync of the named lanes: disabled lanes are
/// skipped (never fetched, never listed), enabled lanes
/// sync provider-direct regardless of the auto toggle
/// (manual means now). Returns `(refreshed, failed,
/// skipped, last error, revived deprecations)`.
pub(crate) async fn refresh_lanes(
    state: &std::sync::Arc<AppState>,
    lanes: &[&str],
) -> (Vec<String>, Vec<String>, Vec<String>, String, usize) {
    let mut refreshed = Vec::new();
    let mut failed = Vec::new();
    let mut skipped = Vec::new();
    let mut last_error = String::new();
    let mut revived = 0;
    let mut raw = fresh_raw(state);
    for lane in lanes {
        if !crate::dashboard::stub::connection_flags(&raw, lane).0 {
            skipped.push((*lane).to_string());
            continue;
        }
        match sync_lane(state, lane).await {
            Ok(models) => {
                let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
                let (next, count) =
                    crate::dashboard::stub::clear_live_deprecations(&raw, lane, &ids);
                if let Some(next) = next {
                    raw = next;
                    revived += count;
                }
                refreshed.push((*lane).to_string());
            }
            Err(error) => {
                failed.push((*lane).to_string());
                last_error = error;
            }
        }
    }
    if revived > 0 {
        let _ = persist_raw(state, &raw);
    }
    if !refreshed.is_empty() {
        prune_dead_models(state, "sync");
    }
    (refreshed, failed, skipped, last_error, revived)
}

/// Background auto-sync pass: sync every lane that is due
/// (auto toggle on, provider enabled, interval/backoff
/// elapsed). Toggle off or disabled = no fetch at all.
pub(crate) async fn sync_due_lanes(state: &std::sync::Arc<AppState>) {
    let raw = fresh_raw(state);
    let settings = crate::sync::models::SyncSettings::from_raw(&raw);
    let now = now_ms();
    for lane in router_providers::models_sync::LANES {
        let enabled = crate::dashboard::stub::connection_flags(&raw, lane).0;
        let due = state.model_sync.lock().is_ok_and(|store| {
            store
                .lane(lane)
                .due(now, settings.interval_ms, settings.auto_for(lane), enabled)
        });
        if due && sync_lane(state, lane).await.is_ok() {
            prune_dead_models(state, "sync");
        }
    }
}

pub(crate) fn catalog_state_view(state: &AppState) -> Value {
    model_sync_view(state)
}

pub(crate) async fn api_models_sync(State(state): State, uri: Uri) -> Response {
    let provider = dashboard::query_get(uri.query(), "provider");
    let Some(lanes) = crate::dashboard::stub::sync_lanes(&provider) else {
        return run_write_no_state(&crate::dashboard::writes::error(
            404,
            "no active connections to sync",
        ));
    };
    let raw = fresh_raw(&state);
    let active: Vec<&str> = lanes
        .into_iter()
        .filter(|lane| crate::dashboard::stub::connection_flags(&raw, lane).0)
        .collect();
    if active.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            404,
            "no active connections to sync",
        ));
    }
    let (refreshed, failed, skipped, last_error, revived) = refresh_lanes(&state, &active).await;
    if refreshed.is_empty() && !failed.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            502,
            &format!("model sync failed: {last_error}"),
        ));
    }
    Json(json!({
        "success": true,
        "provider": provider,
        "synced": refreshed.len(),
        "failed": failed.len(),
        "skipped": skipped.len(),
        "revived": revived,
        "lastError": last_error,
        "catalogState": catalog_state_view(&state),
    }))
    .into_response()
}

pub(crate) async fn api_live_catalog_refresh(State(state): State, uri: Uri) -> Response {
    let provider = dashboard::query_get(uri.query(), "provider");
    let Some(lanes) = crate::dashboard::stub::sync_lanes(&provider) else {
        return run_write_no_state(&crate::dashboard::writes::error(
            404,
            &format!("unknown provider: {provider}"),
        ));
    };
    let (refreshed, failed, skipped, _last_error, _revived) = refresh_lanes(&state, &lanes).await;
    if refreshed.is_empty() && !failed.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            502,
            "live catalog refresh failed",
        ));
    }
    Json(json!({
        "success": true,
        "refreshed": refreshed.len(),
        "failed": failed.len(),
        "skipped": skipped.len(),
        "catalogState": catalog_state_view(&state),
    }))
    .into_response()
}

pub(crate) async fn api_version_check(State(state): State) -> Json<Value> {
    let now = now_ms();
    if let Ok(cache) = state.version_cache.lock()
        && let Some((stamp, view)) = cache.as_ref()
        && now - stamp < 3_600_000
    {
        return Json(view.clone());
    }
    // Allowlisted outbound check: this repo's GitHub latest
    // release only. Any failure is hasUpdate:false + note,
    // never a faked update.
    let current = env!("CARGO_PKG_VERSION");
    let fetched = async {
        let client = wreq::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .ok()?;
        let response = client
            .get("https://api.github.com/repos/jamesandrs/9router-rs/releases/latest")
            .header("user-agent", "9router-rs")
            .header("accept", "application/vnd.github+json")
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.text().await.ok()?;
        let parsed: Value = serde_json::from_str(&body).ok()?;
        let tag = parsed.get("tag_name")?.as_str()?.to_string();
        let url = parsed
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Some((tag, url))
    }
    .await;
    let view = match fetched {
        Some((tag, url)) => crate::dashboard::stub::version_check_view(
            current,
            Some(&tag),
            &url,
            "",
            std::env::consts::OS,
            std::env::consts::ARCH,
            now,
        ),
        None => crate::dashboard::stub::version_check_view(
            current,
            None,
            "",
            "update check unavailable (no release feed answered); self-update is not supported",
            std::env::consts::OS,
            std::env::consts::ARCH,
            now,
        ),
    };
    if let Ok(mut cache) = state.version_cache.lock() {
        *cache = Some((now, view.clone()));
    }
    Json(view)
}
